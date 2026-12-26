# Multi-target protected fleet queries

For joined machines, start with [automatic member routing](../findings/automatic-members.md). The instructions below apply only to explicitly configured v1 viewers.

**Experimental implementation, 23 December 2026.** Koi local `main` integrated shared ports at `1887cdb4`. See the [three-host streaming results](../findings/shared-listener-soak.md). Koi `b96c7d4c` still requires separate ports and accepts at most 16 entries. See Koi's `docs/design/multi-target-viewers.md` and the [single-viewer instructions](koi-caller-trust.md#outbound-cli-queries). The calling daemon needs collection support. Each target still uses the v1 private listener.

## Configure the caller

Use one elevated Koi Certmesh service with one v1 manifest per viewer. Each manifest pins one target and reserves a distinct hostname and local capability. Set both manifests to listen on the same loopback address, such as `127.0.0.1:8443`, to share a socket. Dedicated ports also work. Assign a unique lowercase DNS label to each viewer. Add one argument per entry to the existing Koi service command. Omit the single-mode `--protected-route` flag on this calling daemon.

```sh
--protected-viewer violet=/etc/koi/viewers/violet.json
--protected-viewer amber=/etc/koi/viewers/amber.json
```

On the same machine, create a separate S² JSON file. This example uses synthetic key IDs. Replace them with independently verified machine key IDs from your roster. The browser URLs must match the local viewers exactly. The two token files contain the original capabilities. Koi's manifests store only their digests.

```json
{
  "version": 1,
  "viewers": [
    {
      "viewer_id": "violet",
      "target": "node-zero",
      "target_id": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
      "browser_url": "https://s2.node-zero.via.desk.lab.internal:8443/",
      "token_file": "/run/credentials/s2/violet"
    },
    {
      "viewer_id": "amber",
      "target": "node-one",
      "target_id": "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
      "browser_url": "https://s2.node-one.via.desk.lab.internal:8443/",
      "token_file": "/run/credentials/s2/amber"
    }
  ]
}
```

Keep the configuration and credentials outside the repository. Use absolute paths to regular files. S² reads up to 4 MiB of configuration. There is no fixed viewer count. The service command must also fit the operating system’s argument length limit. On Unix, prevent group and other users from writing the configuration and make each token file owner-only (0600). On Windows, use user-only ACLs. Each credential is 64 lowercase hex characters with an optional final LF or CRLF. The calling shell needs curl on PATH.

```sh
unset S2_KOI_VIEWER_URL S2_KOI_VIEWER_TOKEN_FILE
export S2_KOI_VIEWERS_FILE="$HOME/.config/s2/viewers.json"
s2 lan/node-one metrics select id,current_value --json
s2 lan/all metrics select id,current_value --json
s2 lan/all doctor --json
```

## Dispatch and failure behavior

- Only direct CLI commands opt in. A malformed configuration, mixed single and collection settings, duplicate viewer IDs, target names, pins or token paths reject fleet dispatch. A missing token file fails just the affected host.
- For inventory the [client](../../crates/s2-fleet/src/viewer.rs) uses Operator `GET /v1/protected-routes/viewers`. Discovery checks the individual `/viewers/{viewer_id}` response against the same instance and generation, independent of list order. Targeted queries go straight to the selected ID. The client asks LinqR to filter `machines` by the pinned key before applying any row limit, so the default page of 64 cannot hide a target. Each exchange rechecks live status, the verified roster, key pin, FQDN and HTTPS origin. No listener status, token or CA survives into the next exchange.
- Each request keeps the exact configured HTTPS name for TLS SNI, certificate validation and Host. Only the TCP destination is pinned to loopback. Koi checks Host, Origin when present, and the selected viewer’s credential on each request before connecting to the target. Merely listing viewers, completing a TLS handshake or rejecting a credential opens no remote session.
- Discovery runs up to eight card requests at once. Each free worker takes the next target. The Koi candidate admits up to eight sessions per viewer and 128 across the collection, plus a separate pool for 128 pending ClientHellos. A saturated viewer rejects excess connections. Execution retains the existing fleet concurrency setting. A protected failure is attributed to the requested host and never retries on ordinary HTTPS, ambient HTTP or another viewer. Other peers keep their own transports. Check `results` and `failures` in the JSON even on exit code zero. Card inventory omits unavailable targets.
- Manifest withdrawal or rotation cancels the affected viewer. A shared signed roster change can cancel every old session. Still-authorized peers can reconnect after convergence. S² never automatically replays a failed mutation.

## Repeat the integration test

Run `scripts/build-release.ps1 -Check` first. The [runner](../../scripts/test-koi-viewers.ps1) expects a local Linux Rust container image with curl, setpriv and GNU coreutils, plus a Cargo registry volume or absolute registry directory containing the locked Koi dependencies. The S² musl target and dependencies must be cached locally.

```powershell
.\scripts\test-koi-viewers.ps1 -KoiRoot ..\koi-prepare-main -Registry koi-linux-cargo
```

The [harness](../../scripts/interop/koi_multi.rs) overlays Koi's test module in a disposable container with networking disabled. It runs an actual Certmesh roster, Operator API, 67 viewers on one loopback listener, two target listeners and [two synthetic S² consumers](../../crates/s2-web/examples/protected_fixture.rs) under different UIDs. It checks that 65 dormant targets with missing credentials receive no connections while the two active viewers return distinct metrics. It also checks reversed inventory order, targeted reads, doctor, independent Local and Mesh previews, missing curl, wrong pin and credential, withdrawal during a held request, rotation and roster removal. This test does not change a running service.

The scan covers all manifests under one 300 ms deadline. Up to 16 file operations can run concurrently, including reads that have timed out. If all read slots stay blocked, Koi withdraws every viewer whose manifest it cannot confirm. The next successful scan can restore the eligible viewers.

## Joint acceptance checks

The shared-port run on 23 December used the Linux x86-64 musl release (SHA-256 prefix `54baf23599dda9e8`) and Koi `c8ce2b37` (identical code at `1887cdb4`). All 67 viewers shared a single port. The two consumers returned the expected metrics. Each of the 65 missing credentials produced a named failure and their shared test address saw no dials. Withdrawing a viewer during a held request preserved its sibling’s generation and result in 272 ms in this run. Credential rotation and signed roster removal passed. A separate single-viewer run confirmed SSE and multipart cancellation. The Koi tests also exercised 33 viewers, 128 simultaneous local TLS sessions, and a blocked manifest reader. Both projects parsed 512 distinct viewer bindings in unit tests.

### Earlier dedicated-port baseline

On 23 December the Linux x86-64 musl release (SHA-256 prefix `2828e0e0f967f5b6`) passed the two-consumer harness against Koi `fa00aed3`. Withdrawing a viewer while its adapter held a metrics request produced a named failure and preserved the other result and generation in 126 ms in this run. Rotation rejected the old token and restored the target with the new one. After signed member removal and roster convergence, the remaining target succeeded. The same release passed a separate single-viewer regression including SSE and multipart cancellation.

The S² harness covers two live synthetic consumers. Koi's separate registry tests cover credential isolation, role checks, listener capacity and revocation. A short functional run does not establish sustained load or hardware readiness.

| Scenario | Required observation |
| --- | --- |
| Two targets, one viewer daemon | Targeted and concurrent fleet metrics return the correct hosts and values. Synthetic previews respect independent Local and Mesh policies. |
| A disappears during a query or its token rotates | A fails by name. B completes on its original generation. Old A credentials fail. |
| A is removed from the signed roster | Both old sessions close. A stays denied. A fresh B request succeeds after roster convergence. Completed rows remain available. |
| Crossed credentials, Host, Origin, SNI, pins or redirects | No payload or credential crosses viewers. No retry through an ordinary route. |
| Missing manifest, duplicate identities or session saturation | Koi isolates invalid entries, rejects ambiguous configurations and preserves unchanged healthy entries on reload. Exercise more than 16 viewers on one socket, stall a viewer and confirm its sibling progresses. |
| Older Koi or singular client | Explicit single mode still works. Collection requests fail closed. A singular client cannot silently adopt one collection entry. |

Use disposable machines and synthetic inputs. Check actual response bodies, per-host failures, membership changes and stream cancellation. Never record credentials or real display frames.
