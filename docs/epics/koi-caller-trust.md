# S² integration gate for verified Koi callers

**Scope** — This document covers the experimental [Koi protected routes v1](https://github.com/sylin-org/koi/blob/675d74b82ce0255f53098799d124f8e2be60c854/docs/design/protected-routes-v1.md) listener on Linux. For the deployed Certmesh path, see [automatic member routing](../findings/automatic-members.md).

| Caller | Local screen policy | Mesh screen policy | Edit policy |
| --- | --- | --- | --- |
| Direct local operator | Allow | Allow | Allow |
| Verified remote member of this space | Deny | Allow | Deny |
| Other network caller or unverified proxy | Deny | Deny | Deny |

## Configuration

Koi owns the two manifests, roster verification, viewer credentials and TLS. Its ordinary route API cannot register a protected endpoint. Single mode supports one protected endpoint per daemon. Collection mode supports multiple outbound viewers. The viewer's browser opens its local Koi URL and authenticates to that viewer. The target connects to the private S² socket.

- Run the consumer under a dedicated UID distinct from Koi. Have the service manager create a private, service-owned runtime directory on each start, for example `RuntimeDirectory=s2-private` with `RuntimeDirectoryMode=0700` when Koi runs as root. A non-root Koi needs directory traversal and socket access through a restricted group. S² checks the peer UID independently. Use a separate writable HOME for the policy. A pre-existing socket is never overwritten.
- Match the absolute socket path and exact lowercase FQDN to the Koi target manifest. Set `consumer_uid` to the S² service UID, and configure the allowed operator's `local_uid` separately. The last argument below is the expected Koi UID. The example assumes root Koi. Use only the fixture for evaluation.
- Koi must be able to negotiate a persistent probe. Its operator-only `GET /v1/protected-routes/status` should report the expected active route. Missing support, an invalid preface, mismatched UID, wrong name, missing probe or stale generation grants no access. A probe disconnect cancels all connections for that generation. Restart with a fresh runtime directory.

```sh
# Build locally. The fixture has no native OS adapter.
cargo build -p s2-web --example protected_fixture
# Run under the dedicated test identity with a disposable HOME.
target/debug/examples/protected_fixture /run/s2-private/verified.sock s2.protected.node.lab.internal 0
```

The native command is `s2 serve-protected <socket> <fqdn> <koi-uid> [--read-only]`. This process loads its policy from the service account, disables outbound fleet execution, and opens no TCP listener, Koi mapping or mDNS advertisement. The [Linux consumer](../../crates/s2-web/src/protected.rs) validates Host and Origin and sets an immutable connection class for the [web router](../../crates/s2-web/src/lib.rs). Forwarding hints never grant a ring. The same rules cover REST, MCP, tiles and composed streams.

## Outbound CLI queries

Use a Koi viewer manifest with prefix `s2` on the **calling** machine. Pin the target machine key ID in Koi. Its machine label must match the S² card ID, ignoring ASCII case. The calling machine needs curl and the local Koi Operator API at a numeric loopback address. Copy the viewer’s exact HTTPS `browser_url` from `GET /v1/protected-routes/status`, including any nonstandard port. The URL below illustrates a viewer on `desk` for target `node`.

Provision the original 64 lowercase hex characters in a private regular file outside the repository. A final LF or CRLF is optional. Use an absolute path, a private parent directory and mode 0600 on Unix or a user-only ACL on Windows. Only the digest belongs in the Koi manifest. Keep the credential out of shell history, command arguments and URLs.

```sh
export S2_KOI_VIEWER_URL=https://s2.node.via.desk.lab.internal:8443/
export S2_KOI_VIEWER_TOKEN_FILE="$HOME/.config/s2/viewer.token"
s2 lan/node metrics select id,current_value --json
s2 lan/node doctor --json
s2 lan/all metrics select id,current_value --json
```

- Direct CLI commands opt in. The HTTP, protected and MCP servers do not inherit permission to use the viewer on behalf of their clients. Unset both variables to return to ordinary discovery.
- The [viewer client](../../crates/s2-fleet/src/viewer.rs) fetches a real card through the viewer, so a targeted request works without an ordinary offer or multicast. It checks the roster, instance, generation, mode, version, listening state, FQDN and exact viewer URL on each exchange. It rereads the token and CA each time. Curl connects directly to loopback with the viewer hostname and certificate validation. Redirects are rejected. A listening viewer can still return a target or policy error.
- The single-mode configuration above accepts one viewer target. For `lan/all`, only that target uses the viewer. Other peers retain their existing transports. A protected failure never retries through ordinary mesh HTTPS or ambient HTTP. Inspect `failures` and `results` even when the CLI exits successfully. Card inventory alone omits unavailable protected targets.
- This transport covers JSON fleet commands and structured queries. Use the viewer's browser URL for interactive Live streams.

## Multi-target viewers

Use [collection mode](multi-target-viewers.md) with a compatible Koi daemon and `S2_KOI_VIEWERS_FILE` for multiple pinned targets on shared or separate loopback ports. Leave the two single-mode variables unset. Each target keeps its own credential and policy.

## Rollout impact

The [ordinary Koi registrar](../../crates/s2-fleet/src/koi.rs) sends opaque HTTPS to a separate LAN-classified listener. Remove old manually configured or persisted mappings to the direct operator listener before rollout. Do not expose private operations over a raw relay. Existing fleet clients still use ordinary HTTPS and can receive 403 under the default Mesh policy. The protected viewer does not automatically upgrade outbound fleet queries. Never use ambient HTTP as a fallback for a verified card. See [route coverage findings](../findings/verified-fleet-routes.md).

## Evidence

On 23 December 2026 an isolated test ran Koi main at `675d74b8` with a disposable signed space, a viewer, a Linux target and an S² fixture under a different UID. The local operator saw Local. The same viewer saw Mesh, was denied PNG, SSE and multipart under Local, then received a PNG, SSE data and two multipart boundaries after the local operator granted Mesh. Both streams closed about 37 ms after member removal in that run. This is one observation. The test used a TLS client in an isolated Linux container.

The Linux release CLI ran against the same Koi revision with its actual loopback Operator API, Certmesh roster, viewer and target in a network-isolated container. Both targeted and `lan/all` queries returned projected metrics without ordinary discovery. The CLI also returned a doctor report. Under Local, the member received HTTP 403 for preview. Under Mesh the member received a synthetic PNG. A wrong token returned 401. Removal closed both live streams in 89 ms in this run and the next CLI query reported the protected target as unreachable. Stopping the viewer produced a per-host transport error.

[Socket tests](../../crates/s2-web/src/protected/tests.rs) cover malformed handshakes, incorrect peers, policy edits, POST, MCP, tiles, origin checks, independent preview and capture grants, and worker cleanup on disconnect and probe withdrawal.

## Hardware evidence and release

An isolated systemd service on Debian 13 with labwc exposed one 800×480 display at 60 Hz. The HTTP checks returned a 320×192 PNG and two multipart frames. No images were saved. This verifies display access only.

Before a live rollout, verify native browser DNS and trust, service identity and display access, downgrade and mixed-version restarts. The system-service wlroots helper requires root, so two root services cannot be used together on this private channel. Verify the Local policy with a local caller and a remote member first. Then apply the approved Mesh overrides locally and repeat with the member and an outsider. Keep other namespaces unchanged. If caller classification regresses, disable the display override and withdraw the affected proxy route. Reverting to Local policy alone cannot protect a route that misclassifies remote callers as local.
