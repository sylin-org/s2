# S² security model and privacy policy reference

This document describes S²'s trust boundaries, default network exposure, caller classification rules, capability policy schema, and current security limitations.

## Execution model and privilege boundaries

- No root daemon: `s2` runs under the caller's OS identity (standard user, `sudo`, or Administrator). It does not install a privileged background daemon or socket.
- Caller-token mutations: service restarts, host renames, and power actions inherit the caller's OS privileges and report `elevation_required: true` in `--dry-run` plans when higher privileges are needed.
- Memory safety: `#![forbid(unsafe_code)]` is enforced in every crate except isolated Win32 FFI modules in `s2-adapter-windows`.
- Zero idle media load: display capture, audio FFT taps, media pipelines, and OS push event monitors activate on demand and tear down when the last subscriber disconnects.
- Zero external web dependencies: the embedded Web Console uses no external CDNs and no `innerHTML`.

## Default network bind and discovery behavior

- CLI mode (`s2 this`, `s2 doctor`, `s2 mcp`): opens no listening sockets and sends no network broadcasts unless you explicitly invoke a fleet command (`lan ...`, `fleet/...`).
- Web/HTTP mode (`s2 serve`, `s2 launch`): binds the IPv4 loopback interface on port `7722` by default.
- mDNS advertising (`_s2._tcp.local.`, UDP `5353`): skipped automatically when bound to an IPv4 or IPv6 loopback address so local console launches do not broadcast host hardware, OS, or anomaly metadata on untrusted Wi-Fi or office networks. mDNS advertising starts only when you bind a non-loopback address, and can be disabled with `--no-mdns`.
- Optional Koi daemon registration (`http://localhost:5641`): enabled opportunistically when a local [Koi](https://github.com/sylin-org/koi) daemon is running. Pass `--no-koi` or set `S2_NO_KOI=1` to disable it completely.
- Safe startup flags:
  - `--read-only` (`--ro`): clamps all `write` and `run` operations to `off` (allowing `--dry-run` previews). Works on `s2 serve`, `s2 launch`, and stdio `s2 mcp`.
  - `--locked`: starts `s2 serve` or `s2 launch` with a runtime safety lock blocking live mutations until unlocked from localhost (`PUT /api/v1/policy {"locked":false}`).
  - `--posture <name>`: overrides the active policy posture (`local_only`, `trusted_mesh`, `trusted_mesh_ops`, `open_lan_read`).

## Trust rings and caller classification

S² classifies every HTTP caller into one of three active trust rings (`off (0) < local (1) < mesh (2) < lan (3)`):

1. `local` applies to direct loopback TCP with a loopback Host and no forwarding hints, or to a private Koi v1 connection classified as local.
2. `mesh` requires a member connection on the [Linux protected listener](docs/epics/koi-caller-trust.md). S² verifies the Koi process UID, expected route name and active registration generation. Koi verifies machine membership. A web certificate, address, host suffix or forwarded header cannot grant membership.
3. `lan` covers other TCP callers, including the separate loopback upstream registered for ordinary Koi HTTPS. A machine in the signed roster using this route still reaches the application as LAN. Existing clients may receive 403 under the default posture.

Keep the direct TCP listener out of proxy configuration. Remove old mappings to the operator port before migration. An opaque relay to a trusted local socket can act with the authority of that socket. Keep sensitive services on the private listener exclusively. Protected mode never publishes a route or opens a TCP port.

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

MCP `tools/list` reflects read-only mode and permitted domain metadata.
`s2_discover` in describe mode uses the permitted schema for `wire_tool`
via `describe_tool`. Field hints list only choices allowed in that clause.
Submitting a hand-written `wire_query` still runs the same checks.

## Browser DNS-rebinding and CSRF defenses

- `Host` validation: HTTP API endpoints reject untrusted external `Host` headers (allowing only `localhost`, `*.localhost`, IP literals, `*.local`, and configured Koi FQDNs) to block DNS-rebinding attacks against `localhost:7722`.
- `Origin` validation: state-changing and POST/PUT endpoints (`PUT /api/v1/policy`, `POST /api/v1/s2`, `POST /mcp`) reject `Origin: null` and cross-origin browser requests whose `Origin` host does not match the request `Host` (or a loopback/Koi origin).
- `GET` read-only invariant: `GET /api/v1/s2` rejects live mutations with `HTTP 405 Method Not Allowed`.
- `policy_path` privacy: `GET /api/v1/policy` omits the local filesystem path (`~/.s2/policy.json`) for non-local callers so OS usernames are not exposed to remote peers.

## Outbound Koi viewer

Only direct CLI commands opt into the [protected viewer](docs/epics/koi-caller-trust.md#outbound-cli-queries). In [collection mode](docs/epics/multi-target-viewers.md), protect the configuration from untrusted writes. Bind each viewer ID to an independently verified full machine key, label, exact origin and unique token file. A binding never gains permission from its position in the Operator inventory. Protect the original capability file and its parent directory with owner-only permissions. Windows operators must set the ACL. The CLI sends the credential to the exact configured loopback HTTPS viewer through curl's standard input. Ordinary Koi routes, ambient peers and inbound server requests never receive that capability. Koi owns target key pinning and membership. The target's S² policy still applies to the member.

## Standalone authentication boundaries (without Koi)

S² does not currently ship built-in bearer-token or password authentication for standalone HTTP servers when Koi is absent:

- On a single-user workstation: keep `s2 serve` / `s2 launch` bound to `localhost:7722` (the default). Local processes running on the same machine can reach `localhost:7722` as `local`; on multi-user shared machines, pass `--read-only` or avoid running `s2 serve`.
- On a LAN without Koi: binding all IPv4 interfaces classifies all remote callers as `lan`. Under the default `trusted_mesh` posture, `lan` callers are denied both telemetry reads and mutations (`403 policy_denied`). Only switch to `--posture open_lan_read` on trusted private networks, or place `s2 serve` behind an authenticating TLS reverse proxy or Koi Certmesh.
- Over stdio MCP (`s2 mcp`): always pass `--read-only` (for example `s2 mcp --read-only`) unless you intentionally want the AI agent to execute live host mutations without `--dry-run`.

## 4-ring capability policy and `~/.s2/policy.json`

Every capability namespace and core telemetry domain (`system.telemetry.<domain>`) is checked against a 4-ring by 4-verb matrix (`off < local < mesh < lan` across `read`, `stream`, `write`, `run`), using longest-prefix namespace matching.

### Postures

| Posture | Default `read` | Default `stream` | Default `write` | Default `run` | Notes |
| :--- | :---: | :---: | :---: | :---: | :--- |
| `local_only` | `local` | `local` | `local` | `local` | Strictest posture; denies all remote `mesh` and `lan` access |
| `trusted_mesh` *(default)* | `mesh` | `mesh` | `local` | `local` | Verified Koi mesh peers can read and stream telemetry; mutations remain local |
| `trusted_mesh_ops` (`mesh_ops`) | `mesh` | `mesh` | `mesh` | `mesh` | Allows verified Koi mesh operations while preserving strict local privacy overrides and hard-rejecting unverified `lan` mutations |
| `open_lan_read` | `lan` | `lan` | `local` | `local` | Allows unverified LAN reads/streams; mutations remain local |

### Built-in strict privacy overrides

Regardless of posture, these sensitive namespaces keep strict defaults unless explicitly widened from localhost:

| Namespace | Default rings |
| :--- | :--- |
| `system.display.capture`, `system.display.preview`, `system.display.virtual` | `read=local`, `stream=local` |
| `system.console` | `read=local`, `stream=local`, `write=off`, `run=off` |
| `system.file.read` | `read=local`, `stream=local` |
| `system.audio.devices.recording` | `read=local`, `stream=local` |
| `system.clipboard` | `read=local`, `stream=off` |
| `system.audio.spectrum` | `stream=mesh` |

### Persistence and fail-closed behavior

- Policy changes (`PUT /api/v1/policy` or Web Console Settings > Policy) are permitted only from `TrustRing::Local`, persist to `~/.s2/policy.json` (`0600` permissions on Unix), and increment `policy_epoch` to invalidate cached codec plans.
- If `~/.s2/policy.json` does not exist, S² uses `trusted_mesh` defaults.
- If `~/.s2/policy.json` exists but cannot be read or contains invalid JSON, S² logs a warning to `stderr` and fails closed to `local_only`.

Set `S2_POLICY_HOT_RELOAD=1` before starting the server to follow policy
file edits. The watcher limits input to 1 MiB. A malformed edit leaves the
last known good policy active. A valid replacement advances the policy epoch.
With the option unset, no policy file watcher runs.

Example `~/.s2/policy.json`:

```json
{
  "posture": "trusted_mesh",
  "defaults": {
    "read": "mesh",
    "stream": "mesh",
    "write": "local",
    "run": "local"
  },
  "overrides": {
    "system.display.capture": { "read": "local", "stream": "local" },
    "system.clipboard": { "read": "local", "stream": "off" },
    "system.console": { "read": "local", "stream": "local", "write": "off", "run": "off" }
  }
}
```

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
