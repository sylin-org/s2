# LinqR-native execution

## Goal

Make a question mean the same thing on a cold read, a changing source and a replay. Remove S² implementations of generic query mechanics. Keep hardware, privacy, evidence and delivery decisions explicit. Use the sibling LinqR disk monitor as a reference for API usage.

## Work and acceptance criteria

| ID | Owner of the behavior | Evidence required |
|---|---|---|
| LQ01 | LinqR bounded answers and codec | Build against current sibling. Preserve row framing for JSON, NDJSON, SSE, CBOR and Protobuf. |
| LQ02 | Shared discovery and authority | Derive keys and offered fields from the schema. Keep CLI, HTTP and MCP on one compiler. Refuse unsupported shapes explicitly. |
| LQ03 | Keyed inventory | One reconciliation path. Reject duplicate keys and incomplete snapshots. Honor selection, event limits and cancellation. |
| LQ04 | Semantic transitions | Reconcile allowed signals before filtering events. Establish one baseline, suppress numerical drift, never echo withdrawn evidence. |
| LQ05 | Source lifecycle | Use existing native wakeups and scoped shared sampling. Check quiet deadlines, policy changes and teardown. |
| LQ06 | Live media | Compile predicates at stream setup. Keep the hot path free of one-row query execution. |
| LQ07 | Conditions and placement | Name reusable typed rules. Preserve unknown, hold, review and duration explanations. |
| LQ08 | Reactive placement | Re-evaluate suitability on demand, retain incomplete fleet evidence and bound temporal state. Distinguish arrivals from current state. |
| LQ09 | Projection cost | Avoid unrequested payload work. Preserve selected values and binary formats. |
| LQ10 | Regression proofs | Compare old and new decisions on generated inputs. Exercise a progressive battery-to-fleet replay without host data. |

## Boundaries

The subscription owns its baseline and limits. Only share work within a compatible source, policy generation and audience. A partial fleet response is evidence of an incomplete observation. A missing reply cannot prove a device disappeared. Native hints invalidate a snapshot. Only an ordered durable source can promise continuous history. Do not publish raw device data or add background probes.

## Release gate

Run the workspace tests serially, strict Clippy and checked local builds including i686. Compare source lines against the working tree immediately before the migration. Separate runtime changes from tests. Deployment is a separate decision.
