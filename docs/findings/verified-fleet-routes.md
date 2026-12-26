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

The [opt-in outbound viewers](../epics/multi-target-viewers.md) can address configured protected peers directly. Ordinary fleet coverage still depends on Koi publication and multicast recovery.

## Automatic offer recovery

The [ordinary server worker](../../crates/s2-cli/src/koi_lifecycle.rs) keeps a separate LAN-classified loopback listener for the lifetime of `s2 serve`. It can start before Koi. It listens to the local Operator's `GET /v1/lifecycle` SSE stream, pauses on stopping or loss of the connection, and retries with a delay that doubles from one second to a maximum of 30 seconds. A successful registration resets the delay. `--no-koi`, `S2_NO_KOI=1` and the protected listener bypass the worker.

On every ready event, including a reconnect to the same instance, the [registrar](../../crates/s2-fleet/src/koi.rs) checks the live daemon ID and current HTTPS mapping. It replaces the complete `s2` owner set with one `PUT /v1/offers`. Both offers use the same isolated upstream and generation. After confirming that the instance ID still matches, it reports HTTP readiness for each endpoint and separate host health for `s2.doctor`. Failed submissions retry. Reconnects leave the durable operator route alone. A route pointing elsewhere blocks republication.

If HTTPS is still starting, S² can initially report local-only offers. It checks again after five seconds. The 60-second health refresh checks the instance and current URL, refreshing evidence with a 90-second lifetime. A daemon returning 404 for lifecycle uses that periodic check. Without an instance ID, S² replaces the pair on each heartbeat. Only the ordinary web and MCP offers participate. No viewer credential or protected route enters the catalog.

### Restart check

1. Start an ordinary S² server with a disposable Koi Operator endpoint. Start Koi afterward. Record the S² process ID, Koi instance ID, and the isolated upstream in the operator route.
2. Query `offers` and `evidence` through `POST /v1/query`. Filter offers by owner `s2`. Join each offer's `endpoint_id` and `generation` to evidence `subject_id` and `generation`. Expect exactly `s2-web` and `s2-mcp`, an `s2.endpoint` observation on each and a distinct `s2.doctor` observation for web.
3. Restart Koi alone with its persisted route and a fresh kernel. Confirm a new instance ID, unchanged S² process and proxy port, and both offers with the current HTTPS origin. Repeat and check for duplicates. The isolated Linux integration test used Koi main at `977d7c77` and changed the HTTPS port on each restart.

With one Linux release process running throughout, the first pair and three evidence rows appeared 0.82 seconds after Koi began accepting requests. The next two Koi instances restored the pair and all three reports in 1.03 seconds each. These are local observations in a network-isolated container. They measure registration, not multicast propagation to other machines.

### Separate client prerequisite

Two Debian 13 observers each queried 14 cards. Eleven hosts had verified routes including the observer. All eleven failed locally because curl was absent. Installing the distribution packages `curl` and `libcurl4t64` restored projected metrics from all eleven on each observer, without a service restart. A later sample found 12 routed responses from 15 cards on each observer. All twelve returned projected rows. Three cards on each observer still had no route. The updated transport reports a missing curl executable as `capability_unavailable` and names the calling machine as the place to install it. This diagnostic was verified separately with curl absent from the test CLI search path.
