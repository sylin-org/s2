# Work packages

Read [the baseline](FINDINGS.md) and [journeys](ACCEPTANCE.md) before editing. S² paths are under `crates/s2-*/src` and Koi paths under `crates/koi/src`. Changes to shared definitions must update every consumer. Run the repository gates plus the linked journey. No platform is covered merely through compilation.

| Package · priority | Implementation and entry points | Acceptance and dependency |
|---|---|---|
| OD1 · P0 | S² spec, CLI exec and engine MCP. Centralize outcome classification. Preserve structured receipts in both success and error paths. | J1. Failed, denied and incomplete work cannot signal success. Dry runs and actual no-ops stay distinguishable. |
| OD2 · P0 | S² CLI startup, serve, logs, adapter setup and runtime. Resolve the managed scope consistently. Retire service snippets, detect the generated task and prevent incompatible reuse. | J2. Real process and log source agree. No competing units or silent safety changes. |
| OD3 · P1 | S² setup reports and Linux firewall probe. Use effective rules where available. Filtering must preserve overall readiness. | J3. No configuration write or firewall widening. |
| OD4 · P1 | S² adapter catalog, evidence and gaps. Declare explicit resource requirements and explain absent endpoints and session boundaries. | J4. Discovery and invocation agree. Feedback respects privacy and points to a supported remedy. |
| OD5 · P1 | S² setup and suggestion execution, optional media providers and cache lifecycle. Select by stable ID, apply through the authorized package operation, recheck and provide the next action. | J5 after OD1 and OD4. Optional never means silently bundled. |
| OD6 · P0 | S² package and update readers. Propagate unavailable and partial checks. | J6. A missing manager, timeout or failed query cannot certify a current system. |
| OD7 · P0 | S² CLI, engine operator and power/update adapters. Separate one-shot foreground execution from managed work. Require successful handoff or wait for verified dispatch. | J7 after OD1. Scheduling, cancellation, completion and failure have distinct evidence. |
| OD8 · P1 | Koi CLI and MCP doctor, host compatibility and fleet projection. Share link assessment and expose incomplete checks. | J8. Compare matching daemon, CLI and agent views. No trust changes for a diagnostic. |
| OD9 · Gate | Both repositories. Reconcile remaining findings, operator docs, deployment and repeatability. | J9 after OD1–8. Coordinator reviews results, unresolved cases and release risk. |

Work in dependency order. OD8 may precede S² work so local builds can run during implementation. Record a newly found defect as D21 or later, attach it to a package and rerun its affected journeys.

## Acceptance added during rollout

- OD4 · D24, D26. Check samples and spectrum independently for playback and recording. A responsive mixer or a display manager alone cannot satisfy J4. Require a decoded recording and frame on a real FreeBSD seat for the two remaining positive cases.
- OD5 · D28. Show package count and transfer size for a native plan even when the manager signals a pending transaction with a nonzero preview exit. Require a complete plan and no diagnostic errors. Verify the selected package remains absent after preview. Never relax apply checks.
- OD6 · D23. An unmeasured count must survive the entire path from adapter to JSON null and the console's Unknown display.
- OD8 · D22, D25. Upgrade the single installed service without overwriting an executing file in place. Repeat the upgrade and check native supervisor state. On Guix give the packaged Shepherd route and refuse competing imperative installs.
- OD9 · D21, D27, D29. Verify static Linux artifacts have no interpreter and run on the destination before switching. Match the active Guix revision, recover from a failed activation, then confirm the running binary. Judge WIC output by successful decode, dimensions and pixel checks independent of relative file sizes.
- OD4 · D30–D31. Prove a signed-in desktop can be read without claiming any physical monitors. Preserve keyed failures and session boundaries. Record a real microphone only after native evidence identifies an input.
- OD9 · D32. Retry through the configured SSH alias. Validate any address change against the existing pinned key. Confirm service identity, independent health and actual build coverage.
- OD8 · D33–D34. Keep external host identity separate from dynamic DNS. Follow the unjoined host's announcement. In a space, reconcile machine records by signed member key and joined link. Keep discovery hints visible for diagnostics and preserve authenticated route checks.
- OD8 · D43. Activate the native CA baseline on NixOS and Guix. Let Koi own the managed Web Root throughout membership changes without rebuilding a generation or changing unrelated trust. Exercise both departure paths, new admissions and normal boot.
- OD8 · D44. Reconcile S² offer URLs on in-place membership and HTTPS changes. Preserve leases, operator precedence, serialized ownership and clean withdrawal. Measure real admission and departure against the affected host's local monotonic clock.
- OD9 · D45. On resume after real deep sleep, check Koi's clock against OS time and signed roster freshness. Preserve lease semantics, clock-skew rejection and all trust checks. Verify peer recovery with the original identity and no service restart. Use the Ubuntu RTC run as the positive case and retain the earlier Guix restart as baseline evidence.
- OD9 · D46. Check the executable and its parents before machine registration. Verify the active service path and protected ownership after installation. Require automatic atomic staging from a writable upload on Linux and FreeBSD. Refuse unsafe destinations. Reject unprotected Windows machine task binaries and preserve unprivileged user scope.

## D47 · Keep a machine available unattended

An operator should be able to ask what could put this machine to sleep, see which setting wins, and preview a persistent change. Use `system.power.policy` for this journey. The original fleet baseline was established with native administration tools.

- Report the active plan, system sleep controls, login screen and desktop overrides separately. Show AC and battery timers, lid behavior and the difference between automatic and deliberate sleep. Identify the provider and scope behind each answer. Report unknown or unsupported settings explicitly.
- Preview the exact changes and warn about battery drain and closed-lid heat. Require explicit apply, existing power permissions and native privilege checks for each target. Preserve locking, display blanking, the power button, critical battery actions and thermal protection.
- Save the prior settings, read back effective values after activation and support restoration. On partial failure undo completed changes and show any remaining differences. Use the same typed result and access checks in CLI, fleet, HTTP and MCP.
- Accept on real Windows, Linux and FreeBSD machines. Exercise a login screen and a signed-in desktop, including a declarative system. Observe peer availability beyond the original idle deadline without an inhibitor or interactive traffic, repeat after reboot, and verify restoration. Include a denied caller and a provider that cannot apply the requested policy.

## D48 · Reconcile native DNS after system activation

Have Koi notice replacement of the active hosts file on NixOS and Guix and reconcile from current membership without waiting for the periodic audit. Preserve unrelated entries, native file protections and the existing trust boundary. Never edit the package store or resurrect routes after departure. On each OS, switch a real generation with both services running. Require native peer lookup and trusted HTTPS to recover without manual repair, reboot or process restart. Repeat after leaving the space and verify continued absence of managed entries.
