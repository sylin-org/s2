# S² architecture audit and candidate verification

[Observation and execution follow-up](observation-execution.md) completed on 20 installations. The JSON and human-readable fleet matrices each returned 400/400 host reports. This follow-up supersedes the earlier candidate digests below.

Reviewed against `baf3ce3` (0.6.6). Source line numbers below refer to that baseline. Test names and implementation links refer to the corrected tree. The three independent reviews covered state machines, duplicated semantics and falsification. A separate integration pass challenged each report against the code, the real HTTP router, fixtures and native hosts. Findings are grouped by the first decision that went wrong.

## What failed in the fleet

The same process could serialize a host rollup and immediately fail to deserialize it. The control experiment used identical bytes, with no network. Decoding the payload as `ThisRollup` succeeded. Decoding it as `S2Response` failed with `invalid type: map, expected f64`. All three initial regressions (rollup, ask, recommendation) went red on the baseline. A corrected Windows client then returned 19/19 results from the existing mixed-version roster before any peer upgrade. The original 18 errors were not evidence of 18 failed transports.

The shared model hides a second decoding step. Self-execution passes a Rust value to the collector. Member execution reads bytes, finds the internal `kind` tag and replays the buffered payload. Serde's format-neutral buffer loses JSON-specific behavior. With the workspace's arbitrary-precision JSON feature, a decimal can reach a typed float as a map. A PID map similarly loses JSON's string-to-integer key handling. Ordinary JSON parsing, a status-200 check and rendering a local rollup all miss this failure.

## Ownership and state transitions

| Owner and source of truth | Legal transitions and guards | Observable consequences |
| --- | --- | --- |
| Command parser, catalog, admission and engine | Parse → resolve resource and operation → authorize the whole request → dispatch. A sequential clause can succeed, fail or return a failed receipt. Concurrent clauses own independent results. | The first failed sequential clause stops dependent work. Completed receipts survive. A caller's presentation request cannot become a peer's internal data format. |
| Peer discovery, transport and collector | Discovered → eligible or skipped → self dispatch or verified member call → typed result or classified failure → optional global reduction. | One result per participating host. Reachability, peer rejection and invalid response are distinct. Sorting and paging are global only when requested. |
| Native service source and impact planner | Observe status and relationships → bind selection → check impact → plan or apply → observe postcondition. | Missing data cannot prove a stopped service or an empty dependency graph. A transition signal is distinct from a completed change. |
| Update manager and power scheduler | Idle → admitted job → ordered steps → failure, dispatched without proof, or verified completion → optional reboot dispatch. A delayed timer can be cancelled, replaced or claimed once. | The live job owns the reservation. Reboot evidence survives dispatch failure. No replay after process restart. |
| Inventory group, client leases and audio tap | First subscriber starts sampling. Live groups admit new clients. Failure or last detach retires a group. A new subscription gets a fresh group. | Cancellation releases sources. A successful audio open does not establish that samples were delivered. |
| Managed systemd registration | Owned unit → disable and stop → pending removal → daemon reload and platform cleanup → absent. | Interrupted cleanup can resume. An unrelated file cannot authorize removal. |
| Placement evaluator | Eligible card → bounded observation → age and scope checks → recommend, busy, insufficient, unsupported or unknown. | Measured free space, installed capacity and freshness have different meanings. Splitting across accelerators requires explicit permission. |

## Ranked findings and corrections

### 1. Critical defect · Typed response decoding depended on the route

Evidence in `s2-engine/src/lib.rs:185–204`, `s2-spec/src/context/host/model.rs:81–95,475`, `s2-engine/src/fleet_exec.rs:260–292` and `s2-fleet/src/http_client.rs:295–319`. A fractional CPU reading is sufficient. Snapshot process keys and nested volume descriptor bounds provided two independent counterexamples.

The [response boundary](../../crates/s2-engine/src/response_wire.rs) owns JSON emission and ingestion. A shared typed payload reader restores JSON semantics after tag buffering. The inner tagged volume type reuses the existing number reader. CLI, MCP, HTTP and the member client use the same envelope. The fix keeps the tag, arbitrary precision, object shape and row values intact. It avoids serializing local calls solely to make them exercise a transport. Peer failures retain their classification, including the distinction between a typed missing entity and a proxy 404.

Live falsification uncovered a second routing decision. After decoding was fixed, all 18 remote hosts returned snapshots, descriptions and ask results, but the local slot tried an impossible member tunnel to itself. The hand-maintained list in [fleet execution](../../crates/s2-engine/src/fleet_exec.rs) recognized rollups and omitted those three reads. The verified self slot now uses the authorized member plan's effects. A saved snapshot, stream or live mutation cannot become a local read. The regression test uses a provider that panics on an attempted self tunnel.

Reversing the direction exposed a third case. A 32-bit Debian caller returned 18 successful rollups while placement saw 19. It repeatedly omitted its own identity, including a direct query to itself. The provider excludes self from member tunnels and local multicast delivery is not guaranteed. Placement already knew how to recognize the missing local slot. Both consumers now share `missing_self_target`. A verified ID is necessary, an existing card or discovery failure takes precedence, and only an authorized finite read or preview may fill the slot. Fleet reads execute the original request directly without manufacturing a card. `verified_self_read_survives_missing_multicast_but_never_overrides_a_denial` covers both outcomes and an unrelated target.

Tests include `tagged_peer_numbers_survive_json_bytes_and_fleet_nesting`, the ask and recommendation cases, `response_wire_entry_points_agree` and `fleet_member_envelopes_round_trip_over_the_real_router`. Malformed numbers still fail. Future internally tagged typed payloads need the same byte-level contract test. A newtype containing another tagged enum can reintroduce the problem inside that enum.

### 2. High defect · Execution and representation could disagree after an effect

Evidence in `s2-web/src/routes/query.rs:414–462`, `s2-node/src/exec.rs:458–580,638`, `s2-fleet/src/fanout.rs:140,330` and `s2-fleet/src/relay.rs:61,245`. An action such as `service/RpcSs plan restart as protobuf` reached the executor before the formatter rejected its receipt. A live action on that path could already have acted. A CBOR request forwarded verbatim could send binary data to a JSON-only member decoder. CLI handling only covered the row variant.

[Command validation](../../crates/s2-engine/src/linq_parser/mod.rs) checks representation before CLI or HTTP dispatch and in nested clause admission. The member request asks for a JSON envelope. The discovery broker's exact card request is preserved. Live preview exposed an additional loss of intent when `fleet/member service.inventory count as ndjson` printed human text. Parsing now retains the requested format on the enclosing fleet command. One finite encoder handles rows, pages, scalars and documents using LinqR framing. TTY summaries, file writes, pretty printing, stream lifetimes and raw media remain surface concerns. The real-router tests cover rejection and JSON override. No live restart was used to prove a representation error.

### 3. High defect · A late runtime read could invalidate a completed batch

Evidence in `s2-node/src/exec.rs:324,584–624` and `s2-engine/src/lib.rs:883–931`. In `get substrate then session do lock`, the CLI could postpone the actual managed-runtime read until after dispatching the next clause. The same postprocessing could discard an earlier receipt when the read failed.

The CLI supplies a [managed reader](../../crates/s2-engine/src/context/runtime.rs) to the authorized engine. The read occurs in its clause. The existing sequential failure path retains earlier receipts and prevents dependent execution. Concurrent clauses keep their independent semantics. `managed_runtime_failure_is_a_clause_failure_before_dependent_actions` uses previews around an injected failure.

### 4. High defect · Update completion could release a job before reboot dispatch

Evidence in `s2-engine/src/update.rs:159–176`, `s2-engine/src/operator.rs:563–596,645–671` and `s2-adapter-linux/src/packages.rs:2965–2984`. A successful Linux installation could queue a five-second timer, release the update slot, then reboot during a second job. A failed reboot callback could lose the fact that installation already required a reboot.

The [update worker](../../crates/s2-engine/src/update.rs) records the reboot requirement before dispatch. The scheduler lets that worker await dispatch or cancellation without holding the queue lock. A foreground completion requiring restart returns `applied_pending_reboot`. A verified empty Linux security selection returns the namespace outcome `no_op`. Tests cover dispatch failure, cancellation, incomplete native proof and generation recovery. Native acceptance still does not prove that the next boot completed.

### 5. High defect · Missing service evidence could imply success

Evidence in `s2-adapter-linux/src/services.rs:423,495–507,1422–1431`, `s2-adapter-windows/src/services.rs:174–197,798–815`, `s2-engine/src/adapter/platform/runtime.rs:6–8` and `s2-engine/src/select_exec/services.rs:83`. A failed OpenRC read followed by enumeration of installed files made a stop look already satisfied. Missing configuration could also contribute zero edges to a disruptive selection.

[OpenRC](../../crates/s2-adapter-linux/src/services.rs) reads runlevels and unused services explicitly, rejects failed or unrecognized status output and no longer fabricates down rows. The default dependency provider fails explicitly. [Windows](../../crates/s2-adapter-windows/src/services.rs) shares its graph collector. A strict SCM-only rejection lost genuine dependency evidence on the live workstation. The corrected collector checks readable service registration when SCM configuration is unavailable, distinguishes absent values from access failures and rejects unresolved graphs. The live dependency and stop-preview tests passed. Native service changes can still race separately timed observations.

### 6. High defect · Page boundaries changed resource identity and completeness

Evidence in `s2-engine/src/context/mod.rs:767–889` and `s2-engine/src/fleet_exec.rs:39–120,531–548`. With 1,001 fixture cards, an unfiltered count returned 1,001, the root claimed 1,000 complete and the last key disappeared. A structured service key containing `@` was rejected before lookup. An empty global card query could return a document to the row merger.

The [resource dispatcher](../../crates/s2-engine/src/context/mod.rs) applies the declared key predicate before pagination, takes at most two matches to detect ambiguity, and shares item-key syntax with the parser. Roots retain the true count and mark truncated inventory incomplete, omitting partial aggregates. Global queries carry an explicit row window. Changing all bare card reads to rows broke Fleet Wall, so that correction was discarded. Tests cover the last key, a missing key, both request spellings, direct and global card shape and Fleet Wall.

### 7. Medium defect · Unknown update evidence appeared as an all-clear

Evidence in `s2-spec/src/context/packages/model.rs:180–182`, Linux `packages.rs:1147–1169,2495–2517`, Windows `packages.rs:1125–1155` and `s2-web/ui/app.js:4516–4532`. A failed firmware probe and a verified empty feed could both display zero. A prior successful job could imply up-to-date after invalidating a cached count.

Pending security and firmware counts are nullable like software counts. Missing evidence survives through the status and UI. A successful empty firmware listing remains zero. A failed installed firmware probe prevents a successful explicit check. Running jobs, failures and reboot requirements take precedence. Consumers reading the count fields directly must accept null. An unavailable feed is not an instruction to install firmware tools.

### 8. Medium defects and concurrency risk · A resource handle was mistaken for liveness

Evidence in `s2-engine/src/watch/inventory.rs:614–647`, `s2-engine/src/watch/events.rs:253–274` and `s2-media/src/dsp.rs:1056`. A subscriber could pass the liveness check as the last lease left. A device could reopen successfully and immediately end every read. An up → stopping → down sequence could report a terminal event too early.

The [watch hub](../../crates/s2-engine/src/watch/inventory.rs) holds one group guard through admission. The reconnect test keeps a retired group alive deliberately. Audio retries reset only after PCM arrives. The synthetic tap test covers immediate EOF, recovery and fatal failure. Service events use both endpoints, so stopping and pausing remain changes until terminal evidence arrives. The admission race was demonstrated by interleaving analysis, not by observing a production hang.

### 9. Medium defect · Removal could strand an unfinished systemd transition

Evidence in `s2-node/src/startup.rs:374–377,594–596,652–693`. Failure after deleting the unit but before reload meant retry saw no file and returned success. SteamOS persistence cleanup could remain undone.

[Startup activation](../../crates/s2-node/src/startup.rs) retains the owned unit under a pending-removal suffix until reload and platform cleanup succeed. Retry skips only the completed disable step. Foreign or conflicting files stop the operation. `interrupted_systemd_uninstall_resumes_at_reload` injects a reload failure. This recovery applies to removals begun with the new protocol. It cannot establish ownership for a file discarded by an older build.

### 10. Medium defect and simplification · Placement could combine incompatible evidence

Evidence in `s2-engine/src/workload_exec.rs:102–154,305–340`, `s2-engine/src/adapter/inventory.rs:305–313` and `s2-spec/src/workload.rs:1056–1186`. A busy measured GPU and a second capacity-only GPU do not prove all devices are busy. A slow fan-out could use a frozen decision time. A local recommendation rebuilt an audit for findings and fetched memory and storage again.

The [evaluator](../../crates/s2-spec/src/workload.rs) compares measured and optimistic availability using the maximum for one device or the sum for permitted splits. A missing measurement that could change the answer yields unknown. A GPU profile with no explicit minimum still needs measurement. A single request-scoped audit feeds the local card, findings and capacity checks. Domain coverage is required before using rows. Live observations use their own start time and the final decision uses completion time. Tests retain deterministic injected time and exercise capacity-only, mixed, split and single-device cases.

## Boundaries of verification

The tests challenge representation, admission, failure handling and recovery. They do not justify broadening policy, retrying an action after losing its receipt, assuming all hardware sources were available, or applying OS updates, power transitions or uninstalls to running machines. The rollout uses previews for mutation surfaces. No peer needs a compiler or a distribution-specific S² binary.

## Reproduction and acceptance

Use a fixture first. Run `cargo test --workspace tagged_peer_numbers -- --test-threads=1` to exercise typed envelopes, then `cargo test -p s2-web fleet_member_envelopes -- --test-threads=1` to traverse the HTTP router. For live acceptance, compare the identity set against a known roster. A result with zero failures can still omit a member.

```sh
s2 fleet/all
s2 fleet/all global host.card --json
s2 fleet/all service.inventory count --json
s2 fleet/all global service.inventory orderby id take 5 select id --json
s2 fleet/all snapshot --json
s2 fleet/all describe audio.playback.volume --json
s2 fleet/all ask gpu --json
s2 fleet/all suitable inference --json
```

The workspace run passed 869 tests. The environment-specific Koi pipe identity test also passed in a separate run. Formatting, whitespace checks, the compatibility ledger check and all ten compatibility tests passed. No new dependencies were introduced.

### Candidate rollout · 2026-12-31

Strict workspace Clippy and `scripts/build-release.ps1 -Check` passed, including Clippy for the three cross targets. These are unpublished 0.6.6 candidates. The existing version number alone cannot identify the corrected build. The final SHA-256 prefixes distinguish it from the intermediate candidate used to uncover the missing self slot.

| Target | Final SHA-256 prefix | Installed and verified |
| --- | --- | ---: |
| Windows x86-64 | `ee3cfdb7e49250eb` | 1 |
| Linux x86-64 musl | `bd8d68fbb5ecade8` | 17 |
| Linux i686 musl | `6077d32212e45248` | 1 |
| FreeBSD amd64 | `0422fd210309f765` | 1 |

All binaries, Debian packages and the Bluefin RPM were built on the workstation. Debian-family hosts used local candidate packages. Other mutable installations received an atomic replacement at the existing binary path, including the OpenRC and runit hosts. Their package databases can still show the prior public version. NixOS and Guix switched the existing declarations to the prebuilt artifact. SteamOS retained its read-only mode and persistence configuration. Windows retained the same elevated interactive task. No public registry, release, operating system or unrelated application was upgraded.

Each of the 20 installations matched its expected binary digest, CLI and daemon version. All effective policy digests and service registration checks matched the original baseline with artifact references normalized. Linux checks included the running executable, FreeBSD checked the running process path and Windows compared the exported task definition. Every local API returned a rollup, a card, a nonempty service count and a dry-run hostname receipt. No hostname was changed.

The first pass covered 19 machines including the workstation. Bluefin was offline and joined the final pass. A separately retired installation was excluded. A transient loss of the SteamOS route during service replacement correctly failed closed. The direct retry succeeded. A FreeBSD update-status read exceeded the harness's 15-second timeout and completed in about 15.3 seconds with a longer deadline. It returned zero pending software updates and unknown security and firmware counts.

### Bluefin 45 · deployment verified

Bluefin returned with S² 0.6.5. Its local RPM candidate `s2-0.6.6-0.audit2.bd8d68fbb5ec.x86_64.rpm` (SHA-256 prefix `74f9afae2bc89c93`) was unsigned. The header, payload and transferred package passed digest checks. Its single installed file matched the standard x86-64 Linux binary byte for byte. No trust settings changed.

The cache-only rpm-ostree preview matched all 11 unrelated package versions. The staged deployment retained the base checksum and changed only S². After live activation and an S² restart, the running executable and CLI matched the candidate digest. The original systemd unit, effective policy and CLI path were unchanged. Both Koi and S² were active. The running tree matched the staged deployment. No reboot was performed. The local RPM replaces the repository package request, so the next public upgrade should switch the S² layer back to the repository package.

### Final live evidence

**All 20 in-scope machines passed.** After Bluefin joined, every installed caller ran `s2 fleet/all` and returned the same 20 identities including itself. This yielded 400 successful host results, zero skipped and zero failed. The 32-bit Debian caller that originally omitted itself returned the full roster. The installed Windows command also exited 0 in human-readable mode. Bluefin successfully queried Windows for a snapshot, a volume description, an ask response and a service count framed as NDJSON.

| Additional check | Observed result |
| --- | --- |
| Installed Windows caller, eight fleet queries | Rollups, cards, global cards, service counts, globally ordered services, snapshots, volume descriptions and ask each returned 20 results without skips or failures. |
| Global aggregation | The card query merged 20 rows. The ordered service query returned the requested five rows. |
| Placement | Local inference evaluated one candidate. Fleet inference evaluated 20. This checks placement decisions only. No inference job was launched. |
| CLI framing | Counts, existence, a cursor page and a service restart preview emitted CBOR and NDJSON. An incompatible Protobuf preview was rejected. |
| Verified peer framing | The remote count and service restart preview returned one fleet envelope in each of CBOR and NDJSON. The Protobuf preview failed before dispatch. |
