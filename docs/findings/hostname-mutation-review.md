# S² hostname changes | Authorization and restart guidance

**29 December 2026 · Implementation review · Baseline v0.6.2 at `d518157b64ca`**

**31 December 2026 · [Published pair and fleet acceptance](#published-pair-and-fleet-acceptance)**

S² 0.6.6 and Koi 2.3.6 are installed on all 20 active machines. The original
name is restored. Windows resolver and SSH timing observations remain open.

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

## Live rename and return on 31 December

The Linux adapter now checks the reported live name after a successful
mutation. It [updates exact previous-name tokens](../../crates/s2-adapter-linux/src/hostname/discovery.rs)
on existing loopback lines and asks a running Avahi instance to change its
inherited label over the system bus. The adapter leaves explicit Avahi names
alone. Missing optional services stay inactive. A failed follow-up is reported
in the receipt because the native rename has already taken effect. This path
applies to S² writes. It does not monitor or edit arbitrary external changes.

The [registrar](../../crates/s2-fleet/src/koi/registration.rs) now compares the
observed name with the last acknowledged name even when the route and Koi
instance are unchanged. It republishes the web and MCP offers together. Both
endpoint reports and the next doctor report use the accepted generation.
Projection-only refreshes retain the previous name if neither Koi nor a fresh
card provides one.

The test used a locally built Debian amd64 package on one Debian 13 member.
An operator first repaired the inherited loopback alias and Avahi state left
by the previous build. The live drill then used two targeted S² writes to
change the hostname and restore it. Both writes updated the kernel, persistent
name, loopback alias and Avahi. No daemon restart was needed between writes.
The policy and service definition matched their original hashes. The same
Certmesh identity remained listed, and a separate Windows user integration
followed its verified name while retaining the SSH key and host pin. Other
client aliases were unchanged. This integration is opt-in and scoped to the
bound identity.

The SSH alias followed each rename in approximately 30 seconds. Membership,
local mDNS advertising and health evidence refresh independently. After
convergence, all 20 active machines agreed on the member and four Certmesh
DNS records. The checked machines, links, DNS, mDNS, services, endpoints and
evidence tables contained neither retired name. The Windows resolver no
longer resolved either old name under `.local` or `.internal`. S² rejected both
retired targets and returned all 20 expected results for the fleet read.

Workspace tests passed (879 plus the separately run live Windows Koi pipe
identity test). Strict Clippy and local release builds passed for Windows
x86-64, static Linux x86-64 and i686, and FreeBSD x86-64. This first pass
deployed the candidate to one Debian member.

## Fleet deployment and second rename on 31 December

All 20 active machines ran the same 0.6.6 development revision after the
rollout. One Debian host was already current. The other 18 remote hosts
and the Windows workstation received the matching local release build.
The retired machine stayed offline. No public release was made.

* Verified installed digests for 17 Linux x86-64 machines, one Linux i686
  machine, one FreeBSD machine and Windows. Checked the running executable
  through Linux process hashes, FreeBSD process inspection and the Windows
  task restart. All 20 policy digests and checked startup settings matched.
  The checks allow the expected executable path changes in declarative OS
  generations. Windows retained its task XML and account.
* Exercised the live host summary, card, service count and dry-run hostname
  mutation on every daemon. Bluefin's local development RPM was unsigned.
  Verified its digest and extracted executable, then confirmed the staged
  package delta contained only S² before applying it live.
* SteamOS exhausted its small `/var` during backup, before replacement.
  Removed the incomplete staging files and verified the original binary.
  The rollout helper now checks capacity and places rollback copies for the
  offloaded install under `/opt/s2`. Relocating three older verified backups
  left 192 MiB available on `/var`. All three machine services remained
  installed under [the SteamOS offload](../adapters/steamos.md) with image
  protection enabled.

The separate Windows Koi integration now follows all 19 active verified
identities. The retired mapping remains static. On a second Debian host,
the installed CLI changed the hostname and restored it through two targeted
writes. The pinned SSH alias followed automatically in 24.8 seconds and
13.0 seconds respectively. All 19 active pinned logins succeeded after
restoration. The original host keys and account selections were retained.

The kernel name, static name and loopback alias followed both writes.
Avahi was inactive and stayed inactive. The hosts file returned byte for
byte, and the S², Koi and Suzu process IDs were unchanged during the drill.
The initial DNS and SSH transition preceded the separate S² mDNS card
refresh. Around a minute into the temporary rename, all observers still
had the previous mDNS record. They converged without a restart before the
return write. Treat alias publication and discovery convergence as separate
checks.

After each transition, all 20 observers agreed on the same member, its four
Certmesh DNS records and the expected SSH projection. No previous label
remained in the checked membership, link, DNS, mDNS, service, endpoint or
evidence tables after convergence. Windows briefly missed the restored
`.local` name even after the Koi tables were current. Repeated lookups
then returned the expected address without a cache flush. The temporary
name no longer resolved via `.local` or `.internal`, and S² rejected it.

After deployment and again after restoration, the installed Windows CLI
returned exactly the expected 20 hosts for each of `fleet/all`,
`fleet/all ask gpu` and `fleet/all describe audio.playback.volume`.
All 120 responses had the expected kind with no skips or failures. A final
independent read confirmed all installed digests and policy hashes. This
exercise covers two Debian rename targets, one with Avahi and one without
an active Avahi service. Other systems were verified as observers and
through dry runs.

## Why publication lagged behind an applied rename

The previous deployment had two clocks. Koi 2.3.4 checked the OS label on
link changes and a 30-second timer. S² followed Koi DNS and activity events
for its web and MCP offers. Its separate mDNS worker rechecked interfaces
every five seconds but acquired the card and local member label only on a
60-second refresh. A refresh that ran before roster acceptance could select
the old label for another cycle.

On the second Debian drill the journal showed the new HTTPS offers about
25.0 and 13.2 seconds after the respective native writes. The previous S²
mDNS record was still visible 71 seconds into the first leg. A new record
was confirmed by 90 seconds. Those are sampling bounds. The advertiser
already unregisters obsolete publications and the library sends goodbye
records. Reducing the advertised TTL would leave the delayed acquisition
in place.

### Invalidation and the hot machine model

The [engine model](../../crates/s2-engine/src/machine.rs) keeps a bounded
machine profile shared by engine clones. CLI and HTTP card reads, Koi health
and mDNS now project the same observations. Listener mode, port, policy
and mesh enrichment are applied at materialization. Placement evidence,
diagnostics and detailed host summaries still take their own fresh samples.
The cache holds no raw process, service, socket or device inventories.

* An applied live hostname write marks identity dirty and sends a best-effort
  hint to the local Koi management origin. The hint contains the observation
  kind only. The OS supplies the active name and Koi governs roster approval.
  Preview, denial, no-op and reboot-pending receipts never send this hint.
* A [committed Koi projection](../../crates/s2-node/src/koi_lifecycle.rs)
  wakes the [mDNS worker](../../crates/s2-node/src/serve_cli.rs) to read the
  active hostname and verified local membership again. No hint is echoed.
  The publisher retains its interface selection and periodic recovery.
* A warm hostname refresh updates only the label. Policy changes reproject
  permissions. A converged service action invalidates the inventory because
  it can change both socket and service health. Card observations expire
  after at most 60 seconds. Koi health accepts samples up to five seconds
  old to share concurrent acquisition. Identity and policy changes never
  extend those deadlines.

A watch revision coalesces requests to reread a single OS observation.
There is no row set or query to reconcile in this signal. LinqR continues
to evaluate queries over the materialized results. The model creates no
additional polling worker. On an older or unavailable Koi daemon the
native mutation stands and normal discovery reconciliation still applies.

### Paired candidate verification on 31 December

One Debian 13 x86-64 member ran the locally built S² candidate and the Koi
observation change isolated against its installed 2.3.4 baseline. Each
candidate used the existing service with a temporary read-only executable
bind. The same S², Koi and Suzu processes stayed up across both writes.
All 20 active machines participated as observers.

The Windows observer opened watches before each write. Times below start
at receipt of the successful S² response on that observer. They measure
the first observed replacement, not a fleet-wide maximum.

| Observed replacement | Temporary name | Original name |
| --- | ---: | ---: |
| Certmesh membership | 200 ms | 1,210 ms |
| All four DNS records | 207 ms | 1,263 ms |
| Verified SSH alias | 464 ms | 1,909 ms |
| S² mDNS instance and host | 1,214 ms | 2,437 ms |

On the target's own clock, Koi recorded each change about 101 ms after
the native write. On both legs the native notification arrived first and
the S² operator hint joined that observation. The test establishes that the
hint reached Koi, but cannot attribute the improvement to either trigger
alone. The journal showed HTTPS offers under the new label after 542 ms
and 1,594 ms. The local card reflected the active name in both directions.
The hosts file was byte-identical on return.

An idle baseline exposed a weakness in the previous check. Only four
observers had the target's S² mDNS entry cached. The other 16 had no S²
records at all. A discovery read populated the records. The stronger
check requires the expected instance, hostname and address as well as
absence of the previous label. All 20 passed at baseline and after each
write. Both legs retained the original member key, link and DNS ownership,
and pinned SSH login worked under each name.

During compilation, one schema query on each leg failed in Koi transport
before S² dispatch. The incidents affected different observers, neither
the renamed member. The repeated temporary-name run returned 60/60
results across GPU, audio schema and host summary reads. The initial
return run returned 59/60. These transport errors are recorded separately
from propagation. The observations do not establish their cause.

The Koi implementation uses a local operator-only
`POST /v1/machine/invalidate` request with `{"kind":"hostname"}`.
Acceptance queues a read. Supplying a replacement name is invalid. Linux
uses a blocking sysctl notification when available. The shared detector
also retains a ten-second OS read fallback. Certmesh separately retries
reconciliation after 30 seconds for unavailable operators. The only
external fact currently accepted is hostname. Other operating systems
use explicit hints and the fallback. Koi's isolated tests exercised the
two triggers independently, including a missed native notification.

Both original services were restored after the drill. The installed and
running digests, systemd definitions, policy, hosts file, verified SSH
markers and account, pin and identity selections matched the baseline.
Temporary systemd overrides and staged binaries were removed. All 20
observers passed the positive discovery check again. This closed the
candidate trial before the public release below.

The final single-threaded workspace test run passed 882 tests. The live
Windows Koi identity test passed separately. Earlier attempts encountered
a missing Rust documentation-test build artifact during concurrent builds
and a Windows condition-variable timing failure under load. The timing
test passed independently and in the final suite without test changes.
Formatting, strict workspace and cross-target Clippy, and the release
builds passed on Windows x86-64, Linux musl x86-64 and i686, and FreeBSD
x86-64. With both original services restored and the local release builds
finished, the installed CLI returned all 20 expected responses for each
of the three fleet reads (60/60, no skips or failures). All 20 positive
discovery checks passed again.

## Published pair and fleet acceptance

On 31 December 2026, the fleet moved to [S² 0.6.6](https://github.com/sylin-org/s2/releases/tag/v0.6.6)
at `c39944a7` and [Koi 2.3.6](https://github.com/sylin-org/koi/releases/tag/v2.3.6)
at `7ce5bec8`. The signed [Linux repositories](https://github.com/sylin-org/packages/commit/919df14b4eb9df8964202a74c0a9730bcb6e3e35)
pin both versions. The retired machine remained excluded.

### Release evidence

- The first S² run was superseded before publication. A test invoked a
  fleet-only API in the minimal build. Separating direct and fleet coverage
  kept the direct check active in both builds. The corrected revision passed
  209 minimal tests, 883 workspace tests and the separately run live Windows
  Koi identity test. Formatting, strict Clippy and the four local release
  builds passed.
- The [S² workflow](https://github.com/sylin-org/s2/actions/runs/53029759902)
  and [Koi workflow](https://github.com/sylin-org/koi/actions/runs/53031429630)
  completed successfully. All nine S² crates and four Koi crates were
  confirmed on crates.io. Both npm packages were confirmed. A fresh Windows
  install of `@sylin-org/s2` reported 0.6.6 and matched the published binary.
- Koi upgraded first. Both keepers retained their identities and settings.
  All 20 local operator requests returned HTTP 202. All 380 directed peer
  links were proven. The workstation verified all 19 remote HTTPS and DNS
  destinations. The S² preflight records still matched on all 20 machines.
- The four S² downloads matched the GitHub digests and release checksums.
  The previous development binaries already reported 0.6.6, so acceptance
  required a digest match. No test host compiled either application.

### Installed state

| Platform | Machines | S² installation evidence |
| --- | ---: | --- |
| Linux x86-64 | 17 | Nine APT upgrades, Alpine APK, Void XBPS, Bluefin RPM and five published binary installs including the Guix and NixOS declarations |
| Linux i686 | 1 | Signed APT package and matching 32-bit executable |
| FreeBSD x86-64 | 1 | Release digest and single running service at the expected executable path |
| Windows x86-64 | 1 | Release digest, one running process and identical elevated task definition |

Void needed an explicit signed index refresh before the dry run. Bluefin
still selected 0.6.5 after metadata refresh. The published 0.6.6 RPM was
verified in an isolated RPM database using the existing Sylin key. Its
payload matched the release binary. The staged package diff contained
only S². Live activation retained the base, Koi and other layers. The
signed RPM remains a local layer. Check repository selection on the next
upgrade. SteamOS retained its read-only mode and sleep configuration.

The installed binaries, native service registrations and S² policies
passed on all 20 machines. Each local service answered a host rollup, a
card, a service count and a dry-run hostname plan (80/80). After the
round trip, a fresh read matched every installed digest and original
policy. All 20 observers reported 19 distinct verified callable remote
peers for each of S² and S² MCP (380/380 per service).

### Published hostname round trip

One Debian 13 member was renamed through the installed S² CLI and then
restored through its new name. The same S², Koi and Suzu processes ran
through both changes. Windows watches started before each write. The
times below measure first observed replacement relative to the successful
S² receipt on Windows. Fleet snapshots were checked separately.

| Observation | Temporary name | Original name |
| --- | ---: | ---: |
| Certmesh member under the same key | 253 ms | 455 ms |
| All four owned DNS records | 254 ms | 580 ms |
| Verified SSH alias | 410 ms | 6,642 ms |
| S² mDNS instance, host and address | 1,429 ms | 1,547 ms |

On both legs the target logged one changed observation with
`source="native" operator_hint=true` about 102 ms after the static
hostname journal entry. Koi combined the triggers, so these measurements
cannot isolate either trigger's effect. The card, static and active OS
names, targeted S² reads and strict SSH login followed both changes.

| Phase | Observers passing | GPU query | Audio schema | Host rollup |
| --- | ---: | ---: | ---: | ---: |
| Published baseline | 20/20 | 20/20 | 20/20 | 20/20 |
| Temporary name | 20/20 | 20/20 | 20/20 | 20/20 |
| Restored name | 20/20 | 20/20 | 20/20 | 20/20 |

Each phase used a targeted discovery read before inspecting the observers.
The checks required the expected mDNS entry, membership, DNS ownership,
link and SSH projection, and checked for stale labels. All 180 fleet
results arrived without skips or failures. S² rejected the temporary
name after restoration. The target hosts file initially differed on return, then matched
its original bytes without intervention. The original service definitions,
process IDs, SSH account, identity selections and verified markers matched
on the final check.

### Remaining observations

- The SSH alias file timestamp independently confirms publication about
  6.596 seconds after the return receipt. The watcher requires a matching
  verified roster and proven link. Its logs cannot distinguish delayed
  evidence, reconnect or scheduling in this run. The alias uses the
  verified address directly.
- Windows intermittently returned error 11001 for IPv4-only `.local`
  lookups even with the correct S² service advertisement. An independent
  address-family-neutral lookup returned the expected IPv4 address.
  Subsequent checks passed with both address families requested together
  and IPv4 alone. The restored `.internal` name resolved and the temporary
  label stopped resolving under both suffixes. Track native resolver behavior separately from
  the Koi discovery records.
