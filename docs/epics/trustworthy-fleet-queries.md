# Epic — Trustworthy observations and fleet workload recommendations

**Status** · Ready for implementation · **Owner** · S² specialist · **Baseline** · `0b3a6f2`

An operator or agent should be able to ask **“Which trusted machine can run this workload, and why?”** and get a useful answer even when one machine is offline, another lacks permissions, and a third has unrelated health warnings. Every verdict must identify the evidence behind it and what the system could not determine.

The first milestone makes local reports trustworthy. The second carries those guarantees across the fleet. The final milestone delivers a read-only recommendation. A single machine must remain useful without Koi.

## Start here

**Pick up S2-01 first.** Read [the repository rules](../../AGENTS.md), then inspect how `run_doctor`, `assemble_this_rollup` and `assemble_machine_card` each use `evaluate_doctor`. Start with a failing test that supplies a rule evaluation error alongside four successful, empty domains. Today an ignored error can leave zero findings and a healthy card.

Use an injected evaluation result or a small pure aggregation helper to exercise the failure deterministically. Pair it with a successful empty audit and with a known finding in a different domain. Keep the first PR focused on this distinction. No live OS changes are needed.

| Work item | Priority | Depends on | Deliverable |
|---|---|---|---|
| [S2-01](#s2-01-observation-coverage) | P0 | — | Coverage, provenance and honest diagnostics |
| [S2-02](#s2-02-service-impact) | P0 | S2-01 | Cross-platform service impact plans |
| [S2-03](#s2-03-koi-integration) | P0 | S2-01 | Trustworthy fleet connections and separate readiness signals |
| [S2-04](#s2-04-capabilities-and-queries) | P1 | S2-01, S2-03 | Capability-aware LinqR queries and comparable GPU measurements |
| [S2-05](#s2-05-workload-recommendations) | P1 | S2-04 | Explainable, read-only workload recommendations |

Use one reviewable PR per item where practical. S2-02 and S2-03 can proceed independently. All P0 items must pass before the fleet milestone ships. Check off criteria only after verification. Record the change reference, evidence and remaining platform gaps in the [handoff log](#handoff-log).

## Ownership across repositories

| Project | Owns | Integration boundary |
|---|---|---|
| **S²** | Native observations, domain meaning, diagnostic rules, authorization, impact and suitability | Keep adapters responsible for native facts. Keep shared decisions in `s2-spec` and `s2-engine`. |
| **Koi** | Peer identity, trust, discovery, routes and endpoint readiness | Consume Koi's established identity and connection assurances. Record missing upstream capabilities as separate work. |
| **LinqR** | Typed expressions, portable queries, execution, reactive operators and codecs | Reuse `WireQuery`, `Feed` and codec contracts. Keep OS-specific eligibility rules in S². |

Start in this repository. Reference Koi's `crates/koi-wire/src/schema.rs` and LinqR's `adapters/linqr-wire`, `linqr-stream` and `linqr-codec` in sibling checkouts when present. Document version and compatibility decisions before changing public schemas. Keep Koi optional and avoid introducing another query language or shared crate solely for this epic.

## S2-01 Observation coverage

**Code** · [Report types](../../crates/s2-spec/src/domains.rs) · [Audit and card assembly](../../crates/s2-engine/src/adapter.rs) · [Engine](../../crates/s2-engine/src/lib.rs)

Koi's `Answer<T>` carries a value, coverage and revision. Align with its available, stale and unavailable states. Represent partial coverage explicitly in S² and document the mapping to Koi. Preserve a reason, source, observation time and revision where known. Keep source freshness separate from the time a response is rendered.

- [x] Preserve per-domain evaluation failures and usable findings. Count only completed checks. Report missing or inaccessible evidence without inventing values.
- [x] Apply one aggregation rule to `doctor`, `this` and `card`. Propagate the outcome through JSON, HTTP, both MCP transports and the console. Ensure discovery descriptors and relevant wire schemas agree.
- [x] Test the following matrix with deterministic fixtures. Preserve known findings when coverage is degraded. A required source that was never observed cannot produce a clean bill of health.

| Observation | Findings | Expected report |
|---|---|---|
| All required checks completed | None | Healthy |
| All required checks completed | Present | Attention with evidence |
| A required check failed, expired or lacked permission | None | Indeterminate with reason |
| Some checks succeeded and others failed | Present | Attention with findings and coverage gaps |

## S2-02 Service impact

**Code** · [Receipts](../../crates/s2-spec/src/receipt.rs) · [Windows SCM](../../crates/s2-adapter-windows/src/services.rs) · [systemd and OpenRC](../../crates/s2-adapter-linux/src/services.rs) · [FreeBSD rc.d](../../crates/s2-adapter-freebsd/src/services.rs)

Linux currently filters direct dependents. FreeBSD traverses transitively but defaults failed reads to empty collections. Windows has native enumeration and a reverse traversal fallback. Preserve what each backend can actually prove.

- [x] Normalize dependency edges with native relationship kinds and coverage. Share cycle-safe traversal, deduplication and stable ordering. Distinguish required, advisory and uncertain relationships.
- [x] State what stop, restart and disable affect now versus at the next boot. Separate confirmed impact from potential impact. Never claim zero dependents after a failed lookup.
- [x] Test a chain, diamond, cycle, inactive service, soft dependency and denied enumeration across adapter fixtures. Assert that dry runs make zero mutation calls. Preserve native action, elevation and convergence fields.

## S2-03 Koi integration

**Code** · [Fleet discovery and execution](../../crates/s2-fleet/src/lib.rs) · [Koi registrar](../../crates/s2-fleet/src/koi.rs) · [Policy](../../crates/s2-spec/src/policy.rs) · [HTTP handlers](../../crates/s2-web/src/lib.rs)

Discovery enriches cards with Koi trust and an HTTPS URL. `remote_exec` currently posts to the advertised address and port over HTTP. `KoiRegistrar::update_health` currently derives endpoint readiness from host anomaly count. Address these as two independently testable changes.

- [x] Track discovered address, verified peer identity and assurance of the actual connection separately. Use Koi's authenticated route for verified operations. If verification is unavailable, report that boundary. Never silently downgrade a verified operation to ambient HTTP.
- [x] Preserve explicit ambient telemetry policy, read-only mode, local-only defaults and the strictest participating source policy for composed media. Remote mutation requires verified identity and explicit authorization. Do not expand permissions.
- [x] Report liveness, endpoint readiness, host health and workload capability independently. A working endpoint can report a faulty peripheral. A healthy host can have an unavailable endpoint. Expired evidence must be identifiable.
- [x] Exercise both cases, absent Koi, a route change, expired trust and a failed connection with local fixtures. Verify that no privileged request falls back to a weaker transport and that standalone local queries still work.

## S2-04 Capabilities and queries

**Code** · [Setup reports](../../crates/s2-spec/src/setup.rs) · [Fleet planner](../../crates/s2-engine/src/lib.rs) · [Watch execution](../../crates/s2-engine/src/watch.rs) · [Windows memory](../../crates/s2-adapter-windows/src/memory.rs) · [Linux memory](../../crates/s2-adapter-linux/src/memory.rs)

- [x] Reconcile `describe`, `capabilities`, `setup --check` and machine cards. Distinguish implementation support, hardware presence, session availability, caller permission and backend. Link an applicable setup action without applying it.
- [x] Preserve reported GPU free memory, driver reservations, OS budgets and computed estimates as distinct evidence. Missing usage must never imply that all memory is free. Test missing DRM counters, NVIDIA reserved memory, Windows PDH and DXGI fallback, and multiple GPUs.
- [x] Send versioned, structured LinqR queries for supported read operations. Prune only on conclusive capability evidence. Keep unsupported versions, policy denials, timeouts and successful empty results distinct. Bound fan-out and preserve per-peer outcomes.
- [x] Compare the same filter and projection locally, over HTTP, via MCP, on watch snapshots and across fleet fixtures. Define per-host versus global ordering, limits and aggregation. Reject unsupported combinations explicitly. Include mixed `and`, `or` and `not` cases that could incorrectly prune peers.

## S2-05 Workload recommendations

**Proposed interface** · `s2 lan/all suitable inference vram=12GiB ram=16GiB`. This is a design example. Check the existing grammar before settling the spelling. Expose the same operation through the existing two-tool MCP surface.

- [x] Start with inference. Declare hard requirements, evidence age limits, permissible measurement scopes and deterministic ranking with a stable tie-breaker. Explain every inclusion, exclusion and uncertainty. Show fleet coverage and the observation time.
- [x] Use per-device available capacity unless the profile explicitly supports splitting a workload. Two 8 GiB GPUs cannot satisfy a single-device 12 GiB requirement. Recheck current evidence before recommending a candidate.
- [x] Add encoding and build profiles using the same result contract once inference passes. Show the decision in the console and structured responses. No reservations, workload launches, installations or machine changes.
- [x] Run the following synthetic demonstration through CLI and MCP. Assert the same decisions and reason codes. Repeat with the eligible peer offline and return no recommendation.

The fixture requires 12 GiB of free dedicated VRAM on one compatible GPU and 16 GiB of free RAM. Unless a row says otherwise, use a verified peer with fresh measurements, 24 GiB free RAM and a compatible GPU.

| Synthetic peer | Evidence for inference | Expected decision |
|---|---|---|
| A | Verified and fresh, compatible GPU, 18 GiB free VRAM, 24 GiB free RAM, unrelated audio warning | Recommend |
| B | Verified, compatible GPU, 24 GiB installed, 6 GiB free | Busy |
| C | Two compatible GPUs with 8 GiB each | Insufficient per device |
| D | Confirmed absence of a compatible accelerator | Unsupported |
| E | Last measurement expired, refresh timed out | Unknown with reason |
| F | Adequate resources advertised, identity unverified | Excluded by trust policy |

## Verification and release

Run the [repository gates](../../AGENTS.md#mandatory-verification-gates) for each change, including the musl release build when targeting Linux fleets.

```sh
cargo test --workspace
cargo clippy --workspace --all-targets --no-deps -- -D warnings
```

Record native Windows, Linux and FreeBSD runs separately from cross-platform fixture tests. Use synthetic identifiers, no real desktop or audio captures, and deterministic clocks for stale evidence. Update affected adapter ledgers, schemas and user-facing examples. Close the epic when all five items pass and the six-peer demonstration is reproducible from a clean checkout.

## Parallel work and follow-ups

- **Release engineering** — Pin compatible LinqR revisions, automate clean builds and platform checks, publish a compatibility matrix and package release artifacts with checksums. Keep portable use independent of mesh onboarding.
- **Maintenance** — Consolidate duplicated MCP contracts and split large modules along the boundaries touched by each change. Add cross-platform conformance, failure recovery, idle load and cancellation benchmarks.
- **Reactive execution** — Measure duplicate telemetry acquisition. Share upstream observations where useful, retain per-subscriber policy and cadence, bound slow consumers and verify teardown after the last subscriber leaves.
- **Next epic** — Verified agent sessions built on snapshots, diffs and receipts. Distinguish observed changes from attributable actions. Defer persistent automation, scheduling and autonomous remediation until observation and authorization guarantees hold.

## Handoff log

| Item | Status | Evidence and next action |
|---|---|---|
| Baseline | Reviewed | At `0b3a6f2`, 379 workspace tests and strict Clippy passed on Windows. Native Linux and FreeBSD runs remain to be verified for new changes. |
| S2-01 | Done (Windows verified; Linux/FreeBSD native pending release) | Unified 3-state `CardHealth` (`ok` \| `attention` \| `indeterminate`) + `ObservationCoverage`/`SourceObservation` (aligned with Koi `Coverage`) in `s2-spec/src/observation.rs`; ablated `DoctorReport.healthy: bool`; consolidated `doctor`/`this`/`card`/`snapshot`/`explain` onto `collect_host_audit` + `aggregate_doctor_report`; propagated through CLI, HTTP, stdio+HTTP MCP, mDNS TXT (`cov=`), and Web Console. Verified 383 workspace tests + 0 Clippy warnings (`observation_coverage_aggregates_all_states_and_freshness_floor`, `truth_matrix_pure_aggregation_distinguishes_all_four_outcomes`, `single_aggregation_rule_agrees_across_doctor_this_card_and_mdns_txt`, `degraded_observation_coverage_propagates_across_http_and_mcp`). Next: S2-02 (Service impact) and S2-03 (Koi integration). |
| S2-02 | Done (Windows verified; Linux/FreeBSD native pending release) | Added `DependencyRelation` (`required` \| `advisory` \| `uncertain`), `ServiceImpactPlan` (immediate vs next-boot, confirmed vs potential, explicit `CoverageState`), and cycle-safe `plan_service_impact` in `s2-spec/src/impact.rs`; attached `MutationReceipt.impact`; wired systemd (`Requires`/`BindsTo`/`PartOf` vs `Wants`), OpenRC (`need` vs `use`/`after`), runit (`sv check`), FreeBSD `rc.d` (`# REQUIRE:`), Windows SCM (`EnumDependentServicesW` + config reverse-BFS fallback distinguishing empty vs `ERROR_ACCESS_DENIED`), `FixtureAdapter`, and CLI rendering (never claiming 0 dependents on unavailable lookup). Verified chain, diamond, cycle, inactive service, advisory dep, denied enumeration, and zero-mutation dry-run across 406 workspace tests + 0 Clippy warnings (`ac1009f`). |
| S2-03 | Done (Windows verified; Linux/FreeBSD native pending release) | Separated discovered address, verified peer identity, connection `TransportAssurance` (`local` \| `koi_verified` \| `ambient_http` \| `unavailable`), endpoint readiness (`s2.endpoint`), and host doctor health (`s2.doctor`) in `s2-fleet/src/{koi,lib,http_client}.rs`. Added `VerifiedHttpsTransport` + `KoiVerifiedTransport` (CA PEM from Koi `/v1/certmesh/web-root`, strict TLS without `-k`, zero silent downgrade to ambient HTTP on TLS failure/route removal/expired trust/unreachable Koi). Hardened `s2-web/src/lib.rs` (`check_mutation_policy`, `lan_exec_handler`, `check_command_policy`) so live remote mutations require verified Koi mesh identity + explicit policy authorization. Verified 407 workspace tests + 0 Clippy warnings (`e4efe46`). |
| S2-04 | Done (Windows verified; Linux/FreeBSD native pending release) | Added `MemoryMeasurementKind` (`direct_free` \| `computed_from_usage` \| `os_budget` \| `capacity_only`) + `MemoryEvidence` (`reported_free_mb`, `reserved_mb`, `os_budget_mb`, `available_measured`) in `s2-spec/src/domains.rs`, wired across Linux (`nvidia-smi` reservations, missing DRM usage never implying 100% free), Windows (PDH 0 MiB + DXGI budget + capacity-only fallback + multi-GPU), and FreeBSD. Reconciled `describe`, `capabilities`, `setup --check` (read-only `setup_item_id` link), and `MachineCard` via `CapabilityStatus`/`CapabilityAvailability` and `reconcile_namespace_descriptors`. Added versioned `VersionedWireQuery` (`v1`, HTTP 426 on mismatch), sound De Morgan `and`/`or`/`not` capability pruning (`can_conclusively_prune_peer_for_vram`), bounded concurrency (`DEFAULT_FLEET_MAX_CONCURRENCY=8`), distinct `FleetFailureKind` + `FleetPeerOutcome`, per-host vs global ordering/limits/aggregation, and 5-surface query parity tests (local, HTTP, MCP, watch, fleet). Verified 426 workspace tests + 0 Clippy warnings (`337dd3f`). |
| S2-05 | Done (Windows verified; native Linux/FreeBSD verification running) | Added explainable, strictly read-only workload recommendation engine in `s2-spec/src/workload.rs` (`WorkloadProfile::{Inference, Encoding, Build}`, `WorkloadSpec`, `WorkloadDecision`, `WorkloadReasonCode`, `evaluate_workload_recommendations` with deterministic clock, per-device VRAM enforcement, permissible measurement scopes, fresh live evidence recheck, unrelated warning preservation, and stable tie-breaker). Wired `s2 lan/all suitable <profile> [vram=...] [ram=...] [cores=...] [disk=...]` (and local `s2 suitable ...`) across `s2-engine`, `s2-cli` (`render.rs`), existing 2-tool MCP (`s2_exec`), `s2-web` (`GET /api/lan/suitable`, `POST /api/exec`, `POST /mcp`), and zero-`innerHTML` Web Console Fleet panel. Verified full 6-peer synthetic matrix (Peers A–F + Peer A offline -> `recommended_host = None`) across BOTH CLI and MCP with identical decisions/reason codes (`s2_05_six_peer_synthetic_workload_demo_cli_and_mcp_parity_plus_offline_flip`, `s2_05_workload_recommendation_http_exec_and_mcp_parity_under_read_only`). 432 workspace tests + 0 Clippy warnings on Windows. |
