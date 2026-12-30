# S² hostname changes | Authorization and restart guidance

**29 December 2026 · Implementation review · Baseline v0.6.2 at `d518157b64ca`**

## Assignment for the architecture specialist

Review the hostname patch against the actual admission, transport and adapter
paths. Challenge the decision to retain local writes by default and allow
read-authorized previews. Return an independent verdict, concrete counterexamples,
any missing tests and the smallest follow-up worth making. Keep the review
read-only. This brief grants no permission to change policy or rename a machine.

1. Trace `s2 fleet/node-a plan set hostname node-b` and the corresponding live
   write through the initiating engine and the destination. Identify where
   verified identity, read/write access, safety controls and OS elevation apply.
   Check direct CLI, HTTP, MCP and nested calls for inconsistent decisions.
2. Does the preview explain blocked writes without creating an authorization
   token? Is the current receipt contract sufficient for automation? Weigh a
   typed advisory against schema and mixed-version costs. Do not infer permission
   by parsing message text.
3. Check whether the previous name in live receipts requires an additional
   read restriction under a custom write-only policy. Consider collisions,
   stale discovery, name reuse, and requests whose acknowledgement is lost.
4. Review each platform's activation and persistence behavior. Identify what
   can be verified locally and which outcomes require a later observation.
   Keep S² independent of downstream applications.

## Incident and diagnosis

During a CachyOS lab exercise with S² 0.6.1, a verified fleet request could
preview a hostname change. The live write returned HTTP 403. Running the same
S² write locally with elevation through verified SSH changed the active and
persistent hostname. A separate bare loopback entry was corrected manually.
Neither S² nor Koi needed a restart for the verified fleet route to work
under the new name. Koi retained the machine's verified identity.

The workstation's hand-maintained SSH alias and a running display service
still used the old name. These observations do not establish that ambient
mDNS, application labels, SSH aliases and verified member discovery refresh
at the same time. No universal propagation deadline was measured.

The denial followed the configured policy. The defects were that a successful
plan omitted a known write blocker and that receipts prescribed a blanket
restart of S² and Koi. The patch addresses those two issues without changing
any grants, daemon settings, service state or wire fields.

## Policy contract

The [host declaration](../../crates/s2-spec/src/context/host.rs) maps
`hostname` to `system.host.name`. The [manifest](../namespaces/MANIFEST.md)
lists declared ceilings. The active [policy](../../crates/s2-spec/src/policy.rs)
applies the posture and most specific applicable override for each verb.
The [security model](../../SECURITY.md) separates trust rings from OS privileges.

| Caller and destination policy | Preview, assuming read access | Live request |
| --- | --- | --- |
| Local, default policy | Show the native plan | Eligible for native checks |
| Verified mesh, default policy | Explain the local write ceiling | Denied |
| Verified mesh, explicit hostname write grant or applicable operations posture | Show the native plan | Eligible for native checks |
| Unverified LAN, even with a permissive write override | Explain the identity requirement | Denied |
| Write disabled, or otherwise permitted but read-only | Explain the blocker | Denied |

Denied reads must still fail before acquiring a hostname preview. A write
grant applies to a ring, not a single peer. Keep the default posture intact.
For an intentional exception, see the [narrow grant and verification procedure](../HOWTO.md#previewing-a-hostname-change).

The [admission plan](../../crates/s2-engine/src/admission.rs) uses read for a
dry run and write for a live set. The [host executor](../../crates/s2-engine/src/context/host.rs)
now uses the existing mutation check to explain a denied write in a successful
preview. Caller policy takes precedence over the read-only warning, matching
[HTTP](../../crates/s2-web/src/routes/query.rs) and [MCP](../../crates/s2-engine/src/mcp.rs).
The live request is checked afresh. A preview's `planned_dry_run` outcome
describes the plan only. A live HTTP policy denial still carries structured
details including the verb, caller ring and required ring.

## Activation and discovery

| Adapter | Evidence and limits |
| --- | --- |
| [Linux](../../crates/s2-adapter-linux/src/hostname.rs) | systemd uses hostnamectl. Other paths can write persistent and active names separately. NixOS provides declarative instructions and rejects an imperative write. |
| [FreeBSD](../../crates/s2-adapter-freebsd/src/hostname.rs) | The live hostname command precedes sysrc persistence. If the latter fails, inspect both states before retrying. |
| [Windows](../../crates/s2-adapter-windows/src/system_name.rs) | An accepted change retains `applied_pending_reboot`. A pending name is distinct from the active name. A no-op carries no new reboot recommendation. |

An adapter receipt describes native command results. Inspect the active name
with `s2 get hostname`. When enabled, the [S² mDNS publisher](../../crates/s2-node/src/serve_cli.rs)
periodically rebuilds its card and can use the local membership ID. The
[verified member path](../../crates/s2-fleet/src/member.rs) authenticates the
destination separately. A successful peer lookup cannot prove that another
consumer has already refreshed. Avoid automatically restarting services,
rewriting SSH aliases, or treating a DNS name as proof of machine identity.

## Regression checks

- [Engine fixtures](../../crates/s2-engine/src/tests.rs) exercise the default
  mesh denial, operations posture, read-only mode, LAN rejection despite a
  permissive override, explicit off, denied reads and moniker handling.
- [HTTP ingress tests](../../crates/s2-web/src/tests.rs) exercise a simulated
  verified caller, successful preview, structured 403, narrow grant, fixture
  apply and revocation. They do not change a real machine name.
- [Linux](../../crates/s2-adapter-linux/src/hostname/tests.rs),
  [FreeBSD](../../crates/s2-adapter-freebsd/src/desktop/tests.rs) and
  [Windows](../../crates/s2-adapter-windows/src/desktop/tests.rs) cover native
  planning guidance. Preserve Windows reboot semantics and NixOS instructions.
- For a future live drill, record identity and name before the operation.
  Compare the local read, persistence, peer discovery and service availability
  independently. Check the old name for disappearance or reassignment. Restore
  the initial name and policy on a disposable target. Never use an uncontrolled
  wildcard rename to test the feature.

## Verification on 29 December

The single-threaded workspace run passed 844 tests. The separately invoked
Windows SYSTEM Koi pipe identity test also passed. The mesh grant and revocation
exercise used the fixture adapter behind HTTP ingress. Only the fixture accepted
a change to a different hostname. Formatting, strict Clippy and the local
release builds passed for Windows x86-64, Linux x86-64 and i686, and FreeBSD
x86-64. FreeBSD coverage was planning tests and cross-compilation only.

The Windows release binary returned a reboot notice on a local preview. A
read-only stdio MCP session and a separate locked HTTP instance both returned
the preview with a live-write warning. The active name stayed unchanged.

The x86-64 Linux binary on Alpine and the i686 binary on Debian both ran in
unprivileged containers with networking disabled. Both reported the planned
rename, recognized the current name and returned `no_op` for a same-name
write. A read-only server in a separate Alpine container
warned on the preview and returned HTTP 403 for the different-name write.
The active name stayed unchanged. These checks do not exercise a privileged
rename, reboot, peer rediscovery or a real fleet policy change.
