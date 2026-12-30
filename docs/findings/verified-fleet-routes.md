# Verified fleet cards with no query route

**23 December 2026 · Debian 13 x86-64 · S² 0.1.0**

S² reproduced the one-reply result on the affected host. Across six read-only metrics queries the same 15 cards participated, 14 had verified identities, none were skipped, and only the local query succeeded. The 13 verified remote failures matched missing Koi routes. The remaining card was ambient and failed separately with OS error 22. Successful results remained in the response.

## Evidence

| Observer and UTC window | Cards | Verified | Remote S² routes in Koi | Metrics replies | Missing route | Ambient failure |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Affected host, 16:40:38–16:40:42 | 15 | 14 | 0 | 1 | 13 | 1 |
| Comparison host, 16:40:37–16:40:41 | 15 | 14 | 12 | 12 | 2 | 1 |
| Affected host, 16:42:53–16:42:58 | 15 | 14 | 0 | 1 | 13 | 1 |
| Affected host, 16:44:06–16:44:11 | 15 | 14 | 0 | 1 | 13 | 1 |

Each row covers two matching queries. Route counts exclude the observer’s own route. One route on the comparison host had no corresponding card. Of its two verified cards without a matching route, one had an mDNS route offer and the other had none at sampling time. The comparison demonstrates observer-specific coverage. It does not establish why either particular peer was absent.

The affected host had an active Koi HTTPS listener and a 20-machine roster. Koi returned zero mDNS records, zero remote `_koi-route._tcp` offers and zero mesh routes. A service journal entry recorded “No such device” during multicast startup and continuation without multicast. No Koi UDP 5353 socket was present during the check. The independent S² browser still found the cards. The comparison host had a Koi socket, 110 mDNS records and 15 distinct remote S² route advertisements in a separate sample. Counts can change between discovery snapshots.

This explains why refreshing S² discovery alone did not restore coverage in these runs. The measurements do not establish the trigger for the earlier decline or prove which interface was unavailable. No daemon was restarted, no policy was widened, and no credentials, peer IDs or addresses are included here.

## Reproduction and interpretation

1. Sample Koi `GET /v1/certmesh/https-info` and the `machines`, `offers` and `mdns_records` sources via `POST /v1/query`. Page beyond the default 64 rows. Separate the local route from `mesh_routes` with prefix `s2`.
2. Run `s2 lan cards select id,os,health,trust --json`. Refresh the route snapshot, run `s2 lan/all metrics select id,current_value,capacity_value,unit --json` and sample again. Repeat with a fresh CLI process. Join normalized card IDs to queried, skipped, successful and failed hosts. Compare those identities to Koi's roster and route machine names.
3. [Discovery](../../crates/s2-fleet/src/lib.rs) attaches trust independently of an HTTPS URL. Execution checks the live roster and route again. A missing route cannot authorize cached HTTPS or ambient HTTP. Diagnostics now distinguish an unreadable snapshot, zero remote S² routes, and a peer missing from a populated table. They also say whether a URL was present at discovery.
4. **Koi follow-up** — Reproduce startup before a multicast-capable interface is available. Check whether the mDNS engine retries after the interface appears. Expose its degraded state separately from HTTPS health. Verify a socket, incoming offers, selected routes and remote replies after recovery without restarting S². A valid route can still return a policy denial. Test caller authorization separately from discovery.

## Koi specialist follow-up on 23 December

The specialist matched all six failed samples. Koi's startup retry candidate on `codex/release-discovery` (`f655e1d0`, evidence at `130e7365`) recovered from a cold-boot interface error in 7.02 seconds without a daemon restart. One observer returned 7/15 replies. A replacement Debian observer improved from 1/15 to 8/15. Its seven selected remote routes plus the local route matched the eight responders exactly. Six verified routes were still missing and the separate ambient IPv6 error remained. The candidate was unmerged at handoff.

Interface removal and reattachment after a successful join was a separate failure. In Koi's isolated Linux test, the startup-only fix missed seven announcements after device replacement. With `51c9ae7b`, Koi withdrew old observations, reported unavailable coverage during the gap, rejoined and learned fresh advertisements. Short outages between samples or unchanged interface metadata can still escape detection. Evidence is in Koi's `docs/analysis/2026-12-23/verified-callers-native.md` at `2a554ed6`.

Koi main now includes startup and interface recovery at `977d7c77`. A persisted web mapping survived a Koi restart in the specialist's test while the session MCP offer needed republication.

On Koi 2.1, [check the member route](../HOWTO.md#check-a-member-route) with `GET /v1/peers/s2`. A verified roster entry can lack a callable route.

## Automatic offer recovery

The [ordinary server worker](../../crates/s2-node/src/koi_lifecycle.rs) keeps a separate LAN-classified loopback listener for the lifetime of `s2 serve`. It can start before Koi. It listens to the local Operator's `GET /v1/lifecycle` SSE stream, pauses on stopping or loss of the connection, and retries with a delay that doubles from one second to a maximum of 30 seconds. A successful registration resets the delay. `--no-koi` or `KOI_DISABLED=1` skips the worker.

The [registrar](../../crates/s2-fleet/src/koi/registration.rs) checks the daemon instance on every ready event and replaces the `s2` owner's two leased offers in one `PUT /v1/offers`. Koi projects HTTPS routes from those offers. Both use the same isolated listener. The registrar confirms the instance before reporting HTTP readiness for each endpoint and separate host health for `s2.doctor`. Failed submissions retry. S² never writes or deletes an operator mapping.

Koi can accept offers before HTTPS has converged. S² rechecks a publication without an HTTPS URL after one second, then uses the existing 60-second health cycle. The offers and readiness evidence each last 90 seconds. Graceful termination withdraws the pair immediately when Koi is available. A crash leaves a bounded lease. A replacement process can supersede its own previous `offer:s2` projection. An unrelated route pointing elsewhere blocks publication. See [upgrading an older mapping](../HOWTO.md#check-a-member-route).

### Restart check

1. On an installed machine, record both service PIDs and the restricted S² loopback port. Look up `s2` and `s2-mcp` in `koi routes`. Both must have source `offer:s2` and the same restricted port. Never use the operator listener as the upstream.
2. In `koi ask offers`, match the two `s2` offers to `koi ask evidence` by endpoint and generation. Require fresh `s2.endpoint` evidence for both and a separate `s2.doctor` report for web. Confirm HTTPS through a second member's normal DNS and trust store. Check that `GET /api/v1/policy` reports LAN privileges over the proxy.
3. Restart Koi, then S², checking after each. Reverse the order. Restarting Koi preserves the S² listener. Restarting S² may change its port. After each step check the active process, route, offers, evidence and peer HTTPS together.
4. Stop Koi first, then S². Start Koi alone and confirm no S² routes appear before starting S². Repeat with S² stopped first, verify withdrawal while Koi is live, and start S² first. Confirm standalone HTTP works before starting Koi. Recheck the pair after both starts.

### Check the current client

Run `s2 lan/all metrics --json` on the observer. Compare per-host failures with the routes that observer sees. The pure-Rust `koi-wire` client asks local Koi to prove both machines’ identities over `KOI/2`. If that fails, S² reports the failure for that peer and keeps the successful replies.
