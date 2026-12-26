# S² security model and privacy policy reference

This document describes S²'s trust boundaries, default network exposure, caller classification rules, capability policy schema, and current security limitations.

## Execution and exposure

The CLI runs with the invoking account's OS privileges. An HTTP request or scheduled job runs under the server account. A trust ring cannot manufacture a missing OS permission. Conversely, a privileged service may be able to act on resources its clients cannot access directly.

- Start a local inspection session with `s2 serve --read-only --no-mdns --no-koi`. The default TCP bind is `127.0.0.1:7722`. The standalone server has no password or bearer-token login.
- Other local processes can reach a loopback listener. On a shared machine, prefer one-shot commands or a private stdio MCP process. Treat an assistant with write access as an operator.
- A non-loopback listener can advertise a machine card over mDNS on UDP 5353. Use `--no-mdns` to suppress advertisements. Loopback binds skip advertising. Koi integration is separate. Use `--no-koi` or `KOI_DISABLED=1` to disable it.
- `--read-only` prevents live writes and actions. `--locked` sets a runtime lock that a local operator can release. Unlocking cannot override the startup clamp. `--dry-run` previews the operation and can still reveal host data.
- Review `s2 install --machine` carefully. Applying it can install startup under a privileged identity. Protect the executable, configuration, credential paths and parent directories against modification by other users.

## Trust rings and caller classification

A rule specifies the outermost allowed ring. `off` denies access. The active rings in increasing order are `local`, `mesh` and `lan`.

1. **Local** includes direct loopback TCP with a loopback Host and no forwarding hints, plus local CLI and stdio callers.
2. **Mesh** requires an [authenticated member connection](docs/findings/automatic-members.md). Koi authenticates both members. A DNS name, a card or a header alone cannot establish membership.
3. **LAN** covers other TCP callers, including the separate upstream used for ordinary Koi HTTPS. A proxy does not make a caller a verified member. Unverified callers cannot perform live mutations.

Keep the operator listener out of reverse proxy configuration. A proxy that connects to the privileged loopback listener and strips forwarding evidence can make a remote request look local. Limit listening interfaces and firewall rules before widening a posture.

## Query access and discovery

S² checks the caller's source grant before acquiring data. A LinqR `Permit`
then constrains the query for that ring. The `RingGuard` implements `Guard`
checks for each clause. A `Veil` masks sensitive values in the output.
The CLI normally runs as Local. HTTP, watches, typed namespace and resource
queries, and both MCP transports use the caller-scoped engine. Each side of a
join needs its own source grant. A shared sampler confers no access.

For example, Mesh and LAN callers with permission to read processes can receive `[redacted]` in place of a
process executable path. Filtering or sorting by `exe_path` could reveal the
hidden value, so those clauses fail. A change confined to masked or unselected
fields produces no watch update. Off denies access.

MCP `tools/list` reflects read-only mode and permitted resource metadata.
`s2_discover` in describe mode uses the permitted schema for `wire_tool`
via the [shared dispatcher](crates/s2-engine/src/mcp.rs). Field hints list only choices allowed in that clause.
Submitting a hand-written `wire_query` still runs the same checks.

## Browser DNS-rebinding and CSRF defenses

- `Host` validation: HTTP API endpoints reject untrusted external `Host` headers (allowing only `localhost`, `*.localhost`, IP literals, `*.local`, and configured Koi FQDNs) to block DNS-rebinding attacks against `localhost:7722`.
- `Origin` validation: state-changing and POST/PUT endpoints (`PUT /api/v1/policy`, `POST /api/v1/s2`, `POST /mcp`) reject `Origin: null` and cross-origin browser requests whose `Origin` host does not match the request `Host` (or a loopback/Koi origin).
- `GET` read-only invariant: `GET /api/v1/s2` rejects live mutations with `HTTP 405 Method Not Allowed`.
- `policy_path` privacy: `GET /api/v1/policy` omits the local filesystem path (`~/.s2/policy.json`) for non-local callers so OS usernames are not exposed to remote peers.

## Koi API credentials and peer identity

`KOI_TOKEN_FILE` names a private file for the local daemon API. S² reads the file again when creating a client. Use a literal loopback IP and protect the file and its parent directory. The bearer stays on that API connection. Peer requests carry no daemon credential.

For verified peers the [fleet client](crates/s2-fleet/src/member.rs) checks the roster, route, target key and member acknowledgement before sending application data. It refuses stale or ambiguous identities and never retries a failed member request through ambient HTTP. On Windows a standard user can ask the elevated local S² service for a limited set of reads when opening the Koi pipe is denied. The broker rechecks the target pin and accepts only supported read requests.

## Capability policy

Use `GET /api/v1/policy` to inspect the current caller, posture and safety state. A local operator can submit an edit through the Web Console or `PUT /api/v1/policy`. Use the exact `system.*` key from the [manifest](docs/namespaces/MANIFEST.md). An instance rule can narrow access further. For example, the `system.service/k.restart` template applies to all service restarts.

Policy is keyed by canonical addresses. A command moniker does not define a policy prefix. Review the complete policy before deploying a new build. The [policy implementation](crates/s2-spec/src/policy.rs) selects a matching rule for the requested verb, then restricts it for underlying sources, sensitive data and the read-only clamp.

### Postures

| Posture | Default `read` | Default `stream` | Default `write` | Default `run` | Notes |
| :--- | :---: | :---: | :---: | :---: | :--- |
| `local_only` | `local` | `local` | `local` | `local` | Strictest posture; denies all remote `mesh` and `lan` access |
| `trusted_mesh` *(default)* | `mesh` | `mesh` | `local` | `local` | Verified Koi mesh peers can read and stream telemetry; mutations remain local |
| `trusted_mesh_ops` (`mesh_ops`) | `mesh` | `mesh` | `mesh` | `mesh` | Allows verified Koi mesh operations while preserving strict local privacy overrides and hard-rejecting unverified `lan` mutations |
| `open_lan_read` | `lan` | `lan` | `local` | `local` | Allows unverified LAN reads/streams; mutations remain local |

### Built-in privacy limits

| Source | Built-in ceiling |
| --- | --- |
| `system.display.capture`, `system.display.preview`, `system.display.virtual` | Local read and stream |
| `system.console` | Local read and stream, writes and actions off |
| `system.audio.recording.inventory` and sensitive recording resources | Local read and stream |
| `system.audio.playback.samples` | Local read and stream |
| `system.audio.playback.spectrum` | Mesh stream |
| `system.clipboard` | Local read and write, stream off |
| `system.file.read` | Local read and stream for pipeline file inputs |

A broad posture does not automatically expose secret resources. A composed media pipeline must satisfy every input's grant. A grant for inventory metadata cannot start sample capture. Treat screen frames, microphones, clipboard contents, console text and files as private. Use the narrowest explicit rule that meets the task.

### Persistence and fail-closed behavior

- Policy changes (`PUT /api/v1/policy` or Web Console Settings > Policy) are permitted only from `TrustRing::Local`, persist to `~/.s2/policy.json` (`0600` permissions on Unix), and increment `policy_epoch` to invalidate cached codec plans.
- If `~/.s2/policy.json` does not exist, S² uses `trusted_mesh` defaults.
- If `~/.s2/policy.json` exists but cannot be read or contains invalid JSON, S² logs a warning to `stderr` and fails closed to `local_only`.

Set `S2_POLICY_HOT_RELOAD=1` before starting the server to follow policy
file edits. The watcher limits input to 1 MiB. A malformed edit leaves the
last known good policy active. A valid replacement advances the policy epoch.
With the option unset, no policy file watcher runs.

For example, this local policy edit disables process streaming. Send the object to `PUT /api/v1/policy`. Keep the rest of the persisted policy intact.

```json
{"namespace":"system.process.inventory","stream":"off"}
```

Keep a private copy of the previous file. Check effective access from the intended caller after an edit. Test a denied read or stream as well as an allowed one.

## Query traces and stored observations

`linqr-tracing` records query lifecycle metadata. Completion events carry the
canonical domain, elapsed time, output row count, status and error category.
They omit row payloads, predicate literals and raw error messages. This
guarantee covers the query instrumentation. Treat CLI output and captured
HTTP responses as sensitive.

The optional `history` feature stores local observations in `~/.s2/history.db`.
The database can contain **unredacted** rows. S² applies `permit_for_ring`
when serving a query. Direct database access bypasses those checks. Restrict
access to the directory, database and backups. New private directories on
Unix use mode `0700`. The row cap limits retention by count and offers no
secure-erasure guarantee. See [recording and reading history](docs/HOWTO.md#embedding-options-and-history).

## Known limitations and planned hardening

- Structured audit logging for policy edits, safety-lock changes, sensitive captures, and remote mutations is not yet persisted to a dedicated audit log file.
- Optional standalone bearer-token authentication for non-Koi HTTP deployments is planned.

## Reporting security issues

Do not open public issues with exploitable details or private host data. Report security vulnerabilities privately to the repository maintainers via GitHub Security Advisories on `https://github.com/sylin-org/s2/security/advisories`.

During [S²:Prelude](VISION.md#prelude) (all releases before `1.0.0`), only the latest release receives security fixes.
