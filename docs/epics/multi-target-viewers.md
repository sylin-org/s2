# Multi-target fleet queries

For Koi 2.1, [check the member routes](../HOWTO.md#check-a-member-route) from the calling machine. List verified identities with `s2 lan cards where trust=verified`. Run `s2 lan/all metrics --json` and check the result for each host. If one member is unreachable, the other replies remain available.

The measurements below describe the earlier test harness. For current setup, see [automatic member routing](../findings/automatic-members.md).

## Joint acceptance checks

The shared-port run on 23 December used the Linux x86-64 musl release (SHA-256 prefix `54baf23599dda9e8`) and Koi `c8ce2b37` (identical code at `1887cdb4`). All 67 viewers shared a single port. The two consumers returned the expected metrics. Each of the 65 missing credentials produced a named failure and their shared test address saw no dials. Withdrawing a viewer during a held request preserved its sibling’s generation and result in 272 ms in this run. Credential rotation and signed roster removal passed. A separate single-viewer run confirmed SSE and multipart cancellation. The Koi tests also exercised 33 viewers, 128 simultaneous local TLS sessions, and a blocked manifest reader. Both projects parsed 512 distinct viewer bindings in unit tests.

### Earlier dedicated-port baseline

On 23 December the Linux x86-64 musl release (SHA-256 prefix `2828e0e0f967f5b6`) passed the two-consumer harness against Koi `fa00aed3`. Withdrawing a viewer while its adapter held a metrics request produced a named failure and preserved the other result and generation in 126 ms in this run. Rotation rejected the old token and restored the target with the new one. After signed member removal and roster convergence, the remaining target succeeded. The same release passed a separate single-viewer regression including SSE and multipart cancellation.

The short runs used synthetic inputs. See the [three-machine streaming study](../findings/shared-listener-soak.md) for sustained load measurements.
