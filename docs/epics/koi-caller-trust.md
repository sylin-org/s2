# S² integration gate for verified Koi callers

Use [automatic member routing](../findings/automatic-members.md) to check how S² classifies callers. The table assumes the same policy for preview reads and capture streams.

| Caller | Local screen policy | Mesh screen policy | Edit policy |
| --- | --- | --- | --- |
| Direct local operator | Allow | Allow | Allow |
| Verified remote member of this space | Deny | Allow | Deny |
| Other network caller or unverified proxy | Deny | Deny | Deny |

## Configuration

Run the normal elevated S² service on each joined machine with [Koi enabled](../HOWTO.md#koi-companion-settings). On the sending machine, open the local console and choose **Live via Koi**. Local Koi authenticates both machines over `KOI/2`. The receiver checks the requested name and key before applying the [caller policy](../../SECURITY.md#trust-rings-and-caller-classification). Opening the ordinary HTTPS URL gives the caller `lan` permissions.

## Outbound CLI queries

[Check a member route](../HOWTO.md#check-a-member-route) before testing permissions. Compare `s2 lan cards where trust=verified` with `s2 lan/all metrics --json`. A machine can have a verified identity while its endpoint is unavailable.

## Evidence

The following measurements used an earlier Linux test harness. They do not measure Koi 2.1.

On 23 December 2026 an isolated test ran Koi main at `675d74b8` with a disposable signed space, a viewer, a Linux target and an S² fixture under a different UID. The local operator saw Local. The same viewer saw Mesh, was denied PNG, SSE and multipart under Local, then received a PNG, SSE data and two multipart boundaries after the local operator granted Mesh. Both streams closed about 37 ms after member removal in that run. This is one observation. The test used a TLS client in an isolated Linux container.

The Linux release CLI ran against the same Koi revision with its actual loopback Operator API, Certmesh roster, viewer and target in a network-isolated container. Both targeted and `lan/all` queries returned projected metrics without ordinary discovery. The CLI also returned a doctor report. Under Local, the member received HTTP 403 for preview. Under Mesh the member received a synthetic PNG. A wrong token returned 401. Removal closed both live streams in 89 ms in this run and the next CLI query reported the protected target as unreachable. Stopping the viewer produced a per-host transport error.

The [current member tests](../../crates/s2-web/src/member.rs) check the handoff and bind each request to the authenticated target.

## Hardware evidence and release

An isolated systemd service on Debian 13 with labwc exposed one 800×480 display at 60 Hz. The HTTP checks returned a 320×192 PNG and two multipart frames. No images were saved. This verifies display access only.

Before rollout, test the local operator, an authenticated member and an ordinary network caller. Grant only the required preview or capture permissions locally and repeat the checks. If the service classifies a remote caller as local, withdraw the affected route.
